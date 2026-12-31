//! The scheduler: tasks, their kernel stacks and address spaces, and
//! switching between them.
//!
//! Inside jinxed nothing is preempted: a task gives the CPU away only when it
//! yields, sleeps, waits, or ends (cooperative). A program in ring 3 gets a
//! slice (4 ms on the first CPU, 10 on others): the timer then moves it to
//! the back of the queue, so a loop that never calls jinxed can't freeze arcane. jsh goes before the programs
//! when it has something to do, and the programs that waited for something
//! before those that did not.
//!
//! Task 0 is jsh: the boot thread, on the boot stack, with the kernel's page
//! tables, on the first CPU. All of this runs with interrupts off and with
//! jinxed's lock (`cpus`), except while idle. A program may run on any CPU,
//! and go on on another after a switch.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use lang::{sayln, t, tr};

use jinxed::fs::Path;
use jinxed::jsh::Program;
use jinxed::tasks::{Ended, Outcome, State, Table, Task, WaitChild, WaitNow, Wake, INIT, JSH, MAX_TASKS};

use crate::arch::syscall64::Regs;
use crate::arch::{self, fpu, gdt, intr, irq, pit, switch};
use crate::cpus::{self, MAX_CPUS};
use crate::console::ProgramOut;
use crate::cputime;
use crate::process::{self, LoadError, Space};
use crate::hajime;

/// Kernel stack of each task (jsh uses the boot stack). Its lowest page is
/// a guard, left unmapped: a call chain too deep faults (a double fault, on
/// a stack of its own) instead of writing over the next task's stack. The
/// deepest calls (one that opens a stick just plugged in) take about 55 KiB,
/// and the disk's driver comes under them.
const KSTACK_PAGES: u64 = 20;
const KSTACK_SIZE: u64 = KSTACK_PAGES * jinxed::memory::PAGE;
const MS_PER_TICK: u64 = 1000 / pit::HZ;

#[derive(Clone, Copy)]
struct Slot {
    /// Saved stack pointer while the task is not running.
    rsp: u64,
    /// Bottom of its kernel stack, taken at boot and kept for the slot.
    kstack: u64,
    space: Option<Space>,
    /// A frame for its x87, SSE and AVX registers (`arch::fpu`) while it is not
    /// running, so no program can read or upset another's. Kept for the slot.
    fpu: u64,
    /// Where its FS segment starts (a Linux program's thread data).
    fs_base: u64,
    /// Where its GS segment starts (jinxed does not use GS; Firefox's wasm
    /// sandbox does).
    gs_base: u64,
    /// The FS and GS selectors it loaded itself (0: none, the bases above
    /// count), and its thread data descriptor (i386 programs).
    fs_sel: u16,
    gs_sel: u16,
    tls: u64,
    /// Its DS and ES: compatibility mode uses them, and a program may load
    /// any selector there (another one's must not reach it).
    ds_sel: u16,
    es_sel: u16,
    /// Its program came with arcane; and so did all that started it, up to
    /// the user (jsh, the desktop): it does not act for another.
    ours: bool,
    trusted: bool,
}

static mut TABLE: Table = Table::new();
static mut SLOTS: [Slot; MAX_TASKS] = [Slot { rsp: 0, kstack: 0, space: None, fpu: 0, fs_base: 0, gs_base: 0, fs_sel: 0, gs_sel: 0, tls: 0, ds_sel: 0, es_sel: 0, ours: false, trusted: false }; MAX_TASKS];
/// The task each CPU runs (None: it has none, and `idle` runs), and the stack
/// pointer of its `idle` meanwhile.
static mut CURRENT: [Option<usize>; MAX_CPUS] = {
    let mut all = [None; MAX_CPUS];
    all[0] = Some(JSH);
    all
};
static mut RESTING: [u64; MAX_CPUS] = [0; MAX_CPUS];
static mut TICKS: u64 = 0;
/// How many times a CPU went from one task to another.
static SWITCHES: AtomicU64 = AtomicU64::new(0);

fn table() -> &'static mut Table {
    unsafe { &mut *addr_of_mut!(TABLE) }
}

fn slots() -> &'static mut [Slot; MAX_TASKS] {
    unsafe { &mut *addr_of_mut!(SLOTS) }
}

/// The slot of the task this CPU runs, if it has one now.
pub fn running_here() -> Option<usize> {
    // SAFETY: only this CPU changes it.
    unsafe { (*addr_of_mut!(CURRENT))[cpus::me()] }
}

/// Does `cpu` have nothing to run?
pub fn idle_on(cpu: usize) -> bool {
    // SAFETY: only read, and no CPU changes its own without jinxed's lock.
    unsafe { (*addr_of_mut!(CURRENT))[cpu].is_none() }
}

/// The same; jsh's if none (an interrupt while the CPU has nothing to do).
fn current() -> usize {
    running_here().unwrap_or(JSH)
}

/// Since boot, in ms, but for the time the machine slept.
pub fn now_ms() -> u64 {
    now_ns() / 1_000_000
}

/// The same in ns, finer than the ticks where the CPU's counter tells the
/// time. Never goes back, whatever CPU asks.
pub fn now_ns() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = loop {
        // SAFETY: only read.
        let ticks = || unsafe { addr_of_mut!(TICKS).read_volatile() };
        let before = ticks();
        let more = irq::since_tick();
        // (A tick may come in between.)
        if before == ticks() {
            break before * MS_PER_TICK * 1_000_000 + more;
        }
    };
    LAST.fetch_max(now, Relaxed).max(now)
}

/// When `ns` from now are over, for `now_ms`: never too soon. (0: at once.)
pub fn after_ns(ns: u64) -> u64 {
    if ns == 0 { now_ms() } else { now_ns().saturating_add(ns).div_ceil(1_000_000) }
}

/// How long the machine slept in all, in ms.
static mut SLEPT: u64 = 0;

/// Since boot, in ms, the time the machine slept too.
pub fn boot_ms() -> u64 {
    now_ms() + unsafe { SLEPT }
}

/// The same in ns, as `now_ns`.
pub fn boot_ns() -> u64 {
    // SAFETY: as `boot_ms`.
    now_ns() + unsafe { SLEPT } * 1_000_000
}

/// It slept for `ms` just now.
pub fn slept(ms: u64) {
    // SAFETY: jinxed runs one thing at a time, and the timer only reads it.
    unsafe { SLEPT += ms };
}

/// The id of the running task (0: jsh).
pub fn current_id() -> u32 {
    table().get(current()).id
}

/// Wakes jsh: it has something to do (a service to restart).
pub fn wake_jsh() {
    table().wake(JSH);
}

/// The running program's memory (`None` in jsh's task).
pub fn current_space() -> Option<&'static mut Space> {
    slots()[current()].space.as_mut()
}

pub enum SpawnError {
    TooMany,
    OutOfMemory,
    ReadError,
}

/// Starts `program` in a new task, child of the current one; it runs when
/// its turn comes. `background`: jsh reports how it ends.
pub fn spawn(program: &Program, cwd: &Path, background: bool) -> Result<u32, SpawnError> {
    spawn_under(current(), program.name(), background, comes_with(program), || process::load(program, cwd))
}

/// Starts what `load` loads in a new task, child of the current one.
pub fn spawn_loaded(name: &str, load: impl FnOnce() -> Result<Space, LoadError>) -> Result<u32, SpawnError> {
    spawn_under(current(), name, false, false, load)
}

/// Starts `program` as jsh's own (as `go` does), whoever asks.
pub fn launch(program: &Program, cwd: &Path) -> Result<u32, SpawnError> {
    spawn_under(JSH, program.name(), true, comes_with(program), || process::load(program, cwd))
}

/// Is it one of arcane's own? No program can write in their folder.
fn comes_with(program: &Program) -> bool {
    jfs::parent(program.path.as_str()) == jinxed::fs::PROGRAMS_FOLDER
}

/// Did the running task's program come with arcane?
pub fn ours() -> bool {
    slots()[current()].ours
}

/// And did what started it, up to the user?
pub fn trusted() -> bool {
    current() == JSH || slots()[current()].trusted
}

fn spawn_under(parent: usize, name: &str, background: bool, ours: bool, load: impl FnOnce() -> Result<Space, LoadError>) -> Result<u32, SpawnError> {
    let (slot, id) = table().spawn(parent, name, background).ok_or(SpawnError::TooMany)?;
    table().set_started(slot, boot_ms());
    cputime::fresh(slot);
    let by_user = trusted();
    let s = &mut slots()[slot];
    match load() {
        Ok(space) => {
            (s.ours, s.trusted) = (ours, ours && by_user);
            // SAFETY: the slot's own frame, unused while the slot was free.
            unsafe { fpu::reset(s.fpu as *mut u8) };
            (s.fs_base, s.gs_base, s.fs_sel, s.gs_sel, s.tls) = (0, 0, 0, 0, 0);
            (s.ds_sel, s.es_sel) = (gdt::USER_DATA, gdt::USER_DATA);
            // SAFETY: the slot's own kernel stack, unused while the slot was free.
            s.rsp = unsafe { switch::first_stack(s.kstack + KSTACK_SIZE, space.entry, space.start_rsp, space.compat) };
            crate::lx::moves_in(space.linux, slot);
            s.space = Some(space);
            table().set_ready(slot);
            Ok(id)
        }
        Err(e) => {
            table().release(slot);
            Err(match e {
                LoadError::OutOfMemory => SpawnError::OutOfMemory,
                LoadError::ReadError => SpawnError::ReadError,
            })
        }
    }
}

/// Starts a copy of the running program (a Linux thread or fork) in a new
/// task under `parent`, in `space`, going back to ring 3 with `regs` and
/// its FS base at `fs_base`. Its x87 and SSE registers are the caller's.
pub fn clone_task(regs: &Regs, space: Space, parent: usize, thread: bool, fs_base: u64) -> Result<(usize, u32), SpawnError> {
    let name = table().get(current()).name();
    let mut n = [0u8; jinxed::tasks::NAME_MAX];
    let len = name.len();
    n[..len].copy_from_slice(name.as_bytes());
    let name = core::str::from_utf8(&n[..len]).unwrap_or("?");
    let t = table();
    let (slot, id) = if thread { t.spawn_thread(parent, name) } else { t.spawn(parent, name, false) }.ok_or(SpawnError::TooMany)?;
    t.set_started(slot, boot_ms());
    cputime::fresh(slot);
    let me = &slots()[current()];
    let (gs_base, tls) = (me.gs_base, me.tls);
    let (gs_sel, fs_sel) = selectors();
    let (ds, es): (u16, u16);
    // SAFETY: reads the running task's selectors.
    unsafe { core::arch::asm!("mov {0:x}, ds", "mov {1:x}, es", out(reg) ds, out(reg) es, options(nostack, nomem)) };
    let s = &mut slots()[slot];
    (s.fs_sel, s.gs_sel, s.tls, s.ds_sel, s.es_sel) = (fs_sel, gs_sel, tls, ds, es);
    // SAFETY: the slot's own frame.
    unsafe { fpu::save(s.fpu as *mut u8) };
    s.fs_base = fs_base;
    s.gs_base = gs_base;
    (s.ours, s.trusted) = (false, false);
    // SAFETY: the slot's own kernel stack, unused while the slot was free.
    s.rsp = unsafe { switch::fork_stack(s.kstack + KSTACK_SIZE, regs) };
    crate::lx::moves_in(space.linux, slot);
    s.space = Some(space);
    t.set_ready(slot);
    Ok((slot, id))
}

/// The running task's slot.
pub fn current_slot() -> usize {
    current()
}

/// The slots of the tasks that are on a CPU now.
pub fn on_cpus() -> impl Iterator<Item = usize> {
    table().on_cpus()
}

/// The slot of the live task `id`.
pub fn slot_of(id: u32) -> Option<usize> {
    table().find_live(id)
}

/// The id of the task in `slot`, if it ended and was not waited for yet.
pub fn ended_id(slot: usize) -> Option<u32> {
    let t = table().get(slot);
    matches!(t.state, State::Ended(_)).then_some(t.id)
}

/// The id of the task jsh started the running one under.
pub fn current_group() -> u32 {
    table().get(current()).group
}

/// The id of the parent of the task in `slot`, for Linux programs.
pub fn parent_id(slot: usize) -> u32 {
    let p = table().get(slot).parent;
    if p == JSH { INIT } else { table().get(p).id }
}

/// The running task waits until `wake_slot` or the time `until` (ms).
pub fn block(until: Option<u64>) {
    table().block(current(), Wake { until, ..Wake::default() });
    schedule();
}

/// Did task `id`, which the running one started, end?
pub fn has_ended(id: u32) -> bool {
    table().find(id).is_none_or(|s| matches!(table().get(s).state, State::Ended(_)))
}

/// It goes on if it waits; and if it runs on another CPU, it looks at its
/// signals soon.
pub fn wake_slot(slot: usize) {
    table().wake(slot);
    poke(slot);
}

/// A child that ended of the program whose main thread is task `leader`
/// (`Table::wait_child`).
pub fn wait_child(leader: u32, keep: bool, pick: &mut dyn FnMut(usize, u32) -> bool) -> WaitChild {
    // Looked for each time: the main thread may have ended meanwhile.
    table().find_live(leader).map_or(WaitChild::NoChild, |parent| table().wait_child(parent, keep, pick))
}

/// The running thread of that program waits until something happens to a
/// child of it, or it is woken.
pub fn block_for_child(leader: u32) {
    if let Some(parent) = table().find_live(leader) {
        table().block(current(), Wake { child: Some(parent), ..Wake::default() });
        schedule();
    }
}

pub fn wake_parent(parent: usize) {
    table().wake_parent(parent);
}

/// The slot of task `id`, also when it ended and nobody waited for it yet.
pub fn any_slot(id: u32) -> Option<usize> {
    table().find(id)
}

/// The id, the group, the parent's slot and the name of the task in `slot`.
pub fn id_of(slot: usize) -> u32 {
    table().get(slot).id
}

pub fn group_in(slot: usize) -> u32 {
    table().get(slot).group
}

/// The slot of the task that started the one in `slot` (jsh's: 0).
pub fn parent_slot(slot: usize) -> usize {
    table().get(slot).parent
}

pub fn name_of(slot: usize) -> &'static str {
    table().get(slot).name()
}

fn live(slot: usize) -> bool {
    !matches!(table().get(slot).state, State::Free | State::Ended(_))
}

/// The Linux program state (`Lx`) of the live task in `slot`, or 0.
pub fn linux_of(slot: usize) -> u64 {
    if live(slot) { slots()[slot].space.map_or(0, |s| s.linux) } else { 0 }
}

/// The page tables of the Linux program whose state is at `linux`.
pub fn root_of(linux: u64) -> Option<u64> {
    let slot = crate::lx::slots(linux).find(|&s| linux_of(s) == linux)?;
    slots()[slot].space.map(|s| s.root)
}

/// Each live thread (slot) of the Linux program whose state is at `linux`.
pub fn each_thread(linux: u64, mut f: impl FnMut(usize)) {
    for slot in crate::lx::slots(linux) {
        if linux_of(slot) == linux {
            f(slot);
        }
    }
}

/// The other threads of the running program are in folder `cwd` now, too.
pub fn share_cwd(cwd: &jinxed::fs::Path) {
    let me = current();
    each_thread(linux_of(me), |slot| {
        if let Some(s) = slots()[slot].space.as_mut().filter(|_| slot != me) {
            s.cwd = *cwd;
        }
    });
}

/// How many tasks `group` has, those ended and not waited for too.
pub fn group_size(group: u32) -> usize {
    table().used().filter(|(_, t)| t.group == group).count()
}

/// Each live task of `group`: its slot, id and Linux state (0: none).
pub fn each_in_group(group: u32, mut f: impl FnMut(usize, u32, u64)) {
    for slot in 1..MAX_TASKS {
        let t = table().get(slot);
        if live(slot) && t.group == group {
            f(slot, t.id, linux_of(slot));
        }
    }
}

/// Is the task in `slot` a thread (not the main one of its program)?
pub fn is_thread(slot: usize) -> bool {
    table().get(slot).thread
}

/// Ends the other threads of the running Linux program (those sharing its
/// state at `linux`), each with `outcome`.
pub fn stop_siblings(linux: u64, outcome: Outcome) {
    let me = current();
    for slot in crate::lx::slots(linux) {
        let same = slots()[slot].space.is_some_and(|s| s.linux == linux);
        if slot != me && same && !matches!(table().get(slot).state, State::Free | State::Ended(_)) {
            let _ = finish(slot, outcome);
        }
    }
}

/// Gives the running task a new address space (Linux `execve`): returns
/// the old one, no longer loaded. Its FS base and x87/SSE registers start
/// clean; its name becomes `name`.
pub fn replace_space(new: Space, name: &str) -> Space {
    let s = &mut slots()[current()];
    unsafe { arch::load_cr3(new.root) };
    crate::lx::moves_in(new.linux, current());
    let old = s.space.replace(new).expect("exec without a space");
    (s.fs_base, s.gs_base, s.fs_sel, s.gs_sel, s.tls) = (0, 0, 0, 0, 0);
    gdt::set_tls(0);
    unsafe {
        core::arch::asm!("mov fs, {0:x}", "mov gs, {0:x}", in(reg) 0u64, options(nostack));
        // The new program starts with the usual data segments.
        core::arch::asm!("mov ds, {0:x}", "mov es, {0:x}", in(reg) gdt::USER_DATA as u64, options(nostack));
        arch::wrmsr(arch::FS_BASE, 0);
        arch::wrmsr(arch::GS_BASE, 0);
    }
    fpu::clean();
    table().set_name(current(), name);
    old
}

/// Runs the next ready task on this CPU (the current one if it is the only
/// one), or none (`idle`) until there is one. Interrupts must be off.
fn schedule() {
    let (cpu, cur) = (cpus::me(), running_here());
    let next = table().next_task(cpu, cur);
    if next != cur {
        switch_to(cpu, cur, next);
    }
}

/// The task `cpu` runs, for `cpus::explain`.
pub fn doing(cpu: usize) -> impl core::fmt::Display {
    // SAFETY: only read.
    let slot = unsafe { (*addr_of_mut!(CURRENT))[cpu] };
    core::fmt::from_fn(move |f| match slot.map(|s| table().get(s)) {
        Some(t) => write!(f, "runs {} ({}, {:?})", t.id, t.name(), t.state),
        None => write!(f, "runs nothing"),
    })
}

/// The tasks that could run and have no CPU, for `cpus::explain`.
pub fn tell_ready(out: &mut dyn Write) {
    let _ = write!(out, "stall: {} tasks wait for a CPU:", table().waiting().count());
    for s in table().waiting().take(8) {
        let _ = write!(out, " {} ({}, CPUs {:#x})", table().get(s).id, table().get(s).name(), table().allowed(s));
    }
    let _ = writeln!(out);
}

/// From the timer: a task that could run has no CPU, and none changes its
/// task. Told once (`cpus::explain`). By the ticks that came, not the time,
/// which jumps when a virtual machine stood still.
fn stalled() {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    static TIMES: AtomicU64 = AtomicU64::new(0);
    let n = SWITCHES.load(Relaxed);
    if SEEN.swap(n, Relaxed) != n || table().waiting().next().is_none() {
        TIMES.store(0, Relaxed);
    } else if TIMES.fetch_add(1, Relaxed) > cpus::STALL_MS * pit::HZ as u64 / 1000 {
        cpus::explain(format_args!("no CPU took another task for {} ms", cpus::STALL_MS));
    }
}

/// What a CPU does on its own stack, with the kernel's page tables, when no
/// task can run there: a task that waits is not on any CPU, and another may
/// go on with it.
pub fn idle() -> ! {
    loop {
        schedule();
        if running_here().is_none() {
            cpus::rest();
        }
    }
}

/// From `cur` to `next` on this CPU, `cpu` (None: its `idle`). Comes back when
/// `cur` runs again, which may be on another CPU.
fn switch_to(cpu: usize, cur: Option<usize>, next: Option<usize>) {
    cputime::switch();
    SWITCHES.fetch_add(1, Relaxed);
    table().switched(cpu, cur, next);
    let s = slots();
    let root = next.and_then(|n| s[n].space).map_or(process::kernel_root(), |sp| sp.root);
    if arch::cr3() != root {
        unsafe { arch::load_cr3(root) };
    }
    // SAFETY: jinxed runs one thing at a time.
    let (resting, running) = unsafe { (&mut (*addr_of_mut!(RESTING))[cpu], &mut (*addr_of_mut!(CURRENT))[cpu]) };
    *running = next;
    unsafe {
        if let Some(cur) = cur {
            fpu::keep(s[cur].fpu as *mut u8);
            // The selectors it loaded (an i386 program's thread data in GS)
            // are still in the registers: jinxed does not touch them.
            let (fs, gs, ds, es): (u16, u16, u16, u16);
            core::arch::asm!("mov {0:x}, fs", "mov {1:x}, gs", "mov {2:x}, ds", "mov {3:x}, es", out(reg) fs, out(reg) gs, out(reg) ds, out(reg) es, options(nostack, nomem));
            (s[cur].fs_sel, s[cur].gs_sel, s[cur].ds_sel, s[cur].es_sel) = (fs, gs, ds, es);
        }
        if let Some(next) = next {
            if next != JSH {
                gdt::set_rsp0(s[next].kstack + KSTACK_SIZE);
            }
            fpu::load(s[next].fpu as *const u8);
            // Always: a program can change its FS base without jinxed (loading
            // a segment into FS), and the next one must get its own back.
            core::arch::asm!("mov fs, {0:x}", "mov gs, {0:x}", in(reg) 0u64, options(nostack));
            arch::wrmsr(arch::FS_BASE, s[next].fs_base);
            arch::wrmsr(arch::GS_BASE, s[next].gs_base);
            gdt::set_tls(s[next].tls);
            load_selectors(s[next].fs_sel, s[next].gs_sel, s[next].tls);
            load_data(s[next].ds_sel, s[next].es_sel, s[next].tls);
        }
        let to = next.map_or(*resting, |n| s[n].rsp);
        switch::switch(cur.map_or(resting, |c| &mut s[c].rsp), to);
    }
}

/// A selector a program had loaded, loaded again (before it goes back to
/// ring 3). Only a thread data one that is empty now is left out: it would
/// fault here. Any other selector ring 3 could load, ring 0 can.
fn usable(sel: u16, tls: u64) -> u16 {
    if sel & !3 == jinxed::linux::i386::TLS_SELECTOR & !3 && tls == 0 { 0 } else { sel }
}

fn load_selectors(fs: u16, gs: u16, tls: u64) {
    let (fs, gs) = (usable(fs, tls), usable(gs, tls));
    // SAFETY: selectors of jinxed's GDT that the task could load itself.
    unsafe {
        if fs != 0 {
            core::arch::asm!("mov fs, {0:x}", in(reg) fs as u64, options(nostack));
        }
        if gs != 0 {
            core::arch::asm!("mov gs, {0:x}", in(reg) gs as u64, options(nostack));
        }
    }
}

/// DS and ES as the task had them (as `load_selectors`; null is fine in
/// ring 0).
fn load_data(ds: u16, es: u16, tls: u64) {
    let (ds, es) = (usable(ds, tls), usable(es, tls));
    // SAFETY: selectors of jinxed's GDT that the task could load itself.
    unsafe { core::arch::asm!("mov ds, {0:x}", "mov es, {1:x}", in(reg) ds as u64, in(reg) es as u64, options(nostack)) };
}

/// `set_thread_area` for the running i386 thread: its data segment is
/// `descriptor` (0: none) now and after each switch.
pub fn set_tls(descriptor: u64) {
    let s = &mut slots()[current()];
    s.tls = descriptor;
    gdt::set_tls(descriptor);
    // A GS already holding the selector gets the new base.
    let (fs, gs): (u16, u16);
    // SAFETY: reads the running task's selectors.
    unsafe { core::arch::asm!("mov {0:x}, fs", "mov {1:x}, gs", out(reg) fs, out(reg) gs, options(nostack, nomem)) };
    let tls = jinxed::linux::i386::TLS_SELECTOR & !3;
    let reload = |sel: u16| if sel & !3 == tls { if descriptor == 0 { Some(0) } else { Some(sel) } } else { None };
    // SAFETY: as `load_selectors`; an empty entry gets the null selector.
    unsafe {
        if let Some(v) = reload(fs) {
            core::arch::asm!("mov fs, {0:x}", in(reg) v as u64, options(nostack));
        }
        if let Some(v) = reload(gs) {
            core::arch::asm!("mov gs, {0:x}", in(reg) v as u64, options(nostack));
        }
        let (ds, es): (u16, u16);
        core::arch::asm!("mov {0:x}, ds", "mov {1:x}, es", out(reg) ds, out(reg) es, options(nostack, nomem));
        if let Some(v) = reload(ds) {
            core::arch::asm!("mov ds, {0:x}", in(reg) v as u64, options(nostack));
        }
        if let Some(v) = reload(es) {
            core::arch::asm!("mov es, {0:x}", in(reg) v as u64, options(nostack));
        }
    }
}

/// The running thread's data segment descriptor (`get_thread_area`).
pub fn tls() -> u64 {
    slots()[current()].tls
}

/// The thread data the task in `slot` (a new thread, not run yet) starts with.
pub fn set_tls_of(slot: usize, descriptor: u64) {
    slots()[slot].tls = descriptor;
}

/// The running task's GS and FS selectors (for an i386 signal frame).
pub fn selectors() -> (u16, u16) {
    let (fs, gs): (u16, u16);
    // SAFETY: reads the running task's selectors.
    unsafe { core::arch::asm!("mov {0:x}, fs", "mov {1:x}, gs", out(reg) fs, out(reg) gs, options(nostack, nomem)) };
    (gs, fs)
}

/// Timer interrupt, on the first CPU. A program interrupted in ring 3 goes to
/// the back of the queue. `ticks`: with those before it that did not come.
pub fn on_tick(from_program: bool, ticks: u64) {
    let _jinxed = from_program.then(cputime::enter);
    unsafe { TICKS += ticks };
    cputime::tick(now_ms());
    // Going to sleep, or waking: the devices are not there.
    if crate::suspend::busy() || intr::trying() {
        return;
    }
    arch::mce::tell(&mut crate::serial::Serial);
    if irq::look() {
        table().wake_key();
    }
    crate::sound::tick();
    crate::serial::drain();
    crate::input::tick(now_ms());
    crate::camera::tick(now_ms());
    crate::netdev::poll();
    table().tick(now_ms());
    crate::lx::signal::tick(now_ms());
    stalled();
    if from_program {
        table().slice_over(0);
        schedule();
    }
}

/// The end of a turn on another CPU, whose program was interrupted.
pub fn on_turn() {
    let _jinxed = cputime::enter();
    table().slice_over(cpus::me());
    schedule();
}

/// Another CPU has something for the running program: maybe it may not run
/// here any more.
pub fn on_poke() {
    let _jinxed = cputime::enter();
    if table().allowed(current()) >> cpus::me() & 1 == 0 {
        schedule();
    }
}

/// The task this CPU ran was ended by another one, which has freed all it had
/// but its kernel stack: on to the next.
pub fn leave() -> ! {
    loop {
        schedule();
    }
}

/// In how many ns the first sleeper wakes, if that is before the next tick.
pub fn wakes_in() -> Option<u64> {
    if crate::suspend::busy() || intr::trying() || !arch::clock::steady() {
        return None;
    }
    jinxed::ticks::before_tick(table().next_until()?, now_ns(), pit::HZ)
}

/// The sleepers whose time has come can run: between two ticks.
pub fn wake_sleepers() {
    table().tick(now_ms());
}

/// The CPUs that run tasks from now on. Those of the others wait for one.
pub fn cpus(all: u64) {
    table().cpus = all;
}

/// Which of the CPUs `idle` have something to do now (`Table::to_wake`).
pub fn to_wake(idle: u64) -> u64 {
    table().to_wake(idle)
}

/// The CPUs the task in `slot` may run on.
pub fn allowed(slot: usize) -> u64 {
    table().allowed(slot)
}

/// Sets them; false if none of `cpus` is there.
pub fn allow(slot: usize, cpus: u64) -> bool {
    let done = table().allow(slot, cpus);
    if slot == current() {
        if table().allowed(slot) >> cpus::me() & 1 == 0 {
            schedule();
        }
    } else {
        poke(slot);
    }
    done
}

/// The task in `slot` looks at its signals, and at where it may run, soon.
pub fn poke(slot: usize) {
    if let Some(cpu) = table().cpu_of(slot) {
        cpus::poke(cpu);
    }
}

/// Task `id` was started by jsh itself (`run` or `go`, from the user or
/// the desktop) less than `ms` ago: a window it opens may take the keys.
pub fn started_by_jsh_within(id: u32, ms: u64) -> bool {
    let t = table();
    t.find_live(id).map(|s| t.get(s)).is_some_and(|t| t.parent == JSH && t.group == t.id && boot_ms() - t.started < ms)
}

/// The program jsh runs in the foreground, if task `id` is part of it.
pub fn jsh_foreground_group(id: u32) -> Option<u32> {
    table().foreground_group(id)
}

/// The program task `id` runs, if it lives.
pub fn program_of(id: u32) -> Option<&'static str> {
    let t = table();
    t.find_live(id).map(|s| t.get(s).name())
}

/// True if no other live task has the running one's name, but for those that
/// only wait for what they run apart.
pub fn alone() -> bool {
    let t = table();
    let name = t.get(current()).name();
    !t.used().any(|(s, o)| s != current() && !matches!(o.state, State::Ended(_)) && o.name() == name && !crate::lx::answers(o.id) && !t.used().any(|(c, o)| o.parent == s && crate::lx::answered_by(c) != 0))
}

/// Sets where the running program's FS segment starts.
pub fn set_fs_base(v: u64) {
    slots()[current()].fs_base = v;
    // SAFETY: the running task's own value; the switch restores it.
    unsafe { arch::wrmsr(arch::FS_BASE, v) };
}

pub fn fs_base() -> u64 {
    slots()[current()].fs_base
}

/// Sets where the running program's GS segment starts.
pub fn set_gs_base(v: u64) {
    slots()[current()].gs_base = v;
    // SAFETY: the running task's own value; the switch restores it.
    unsafe { arch::wrmsr(arch::GS_BASE, v) };
}

pub fn gs_base() -> u64 {
    slots()[current()].gs_base
}

/// Where the FS and GS segments of the task in `slot` start (not the running
/// one: a tracer asks).
pub fn bases(slot: usize) -> (u64, u64) {
    (slots()[slot].fs_base, slots()[slot].gs_base)
}

pub fn set_bases(slot: usize, (fs, gs): (u64, u64)) {
    (slots()[slot].fs_base, slots()[slot].gs_base) = (fs, gs);
}

/// The x87, SSE and AVX registers of the program in `slot`, which does not run.
pub fn fpu(slot: usize) -> &'static mut [u8] {
    // SAFETY: the slot's own area, that long, which nothing else uses now.
    unsafe { core::slice::from_raw_parts_mut(slots()[slot].fpu as *mut u8, fpu::size()) }
}

pub fn wake_key() {
    table().wake_key();
}

pub fn wake_output() {
    table().wake_output();
}

pub fn yield_now() {
    schedule();
    // Alone in the queue it goes on: the clock and the other CPUs go first.
    cpus::breathe();
}

pub fn sleep(ms: i64) {
    let until = after_ns((ms.max(0) as u64).saturating_mul(1_000_000));
    table().block(current(), Wake { until: Some(until), ..Wake::default() });
    schedule();
}

/// `wait(id)` from a program: the exit code, -2 if it crashed or was
/// stopped, `None` if there is no such task.
pub fn wait(id: u32) -> Option<i64> {
    let me = current();
    match table().wait(me, id) {
        WaitNow::Done(o) => Some(o.code()),
        WaitNow::NoSuchTask => None,
        WaitNow::Blocked => {
            schedule();
            table().take_result(me).map(|o| o.code())
        }
    }
}

/// jsh waits for its foreground task `id`. Returns its outcome, or `None`
/// when a key was pressed first (jsh reads it, then waits again).
/// It also wakes at `until` (ms), if given.
pub fn wait_foreground(id: u32, until: Option<u64>) -> Option<Outcome> {
    if irq::has_input() {
        return None;
    }
    match table().wait(JSH, id) {
        WaitNow::Done(o) => Some(o),
        WaitNow::NoSuchTask => Some(Outcome::Stopped),
        WaitNow::Blocked => {
            table().block(JSH, Wake { task: Some(id), key: true, until, ..Wake::default() });
            schedule();
            table().take_result(JSH)
        }
    }
}

/// jsh waits for a key, for a program to write over its prompt, or until
/// the time `until` (ms), if given.
pub fn wait_input(until: Option<u64>) {
    if irq::has_input() || until.is_some_and(|t| t <= now_ms()) {
        return;
    }
    table().block(JSH, Wake { key: true, output: true, until, ..Wake::default() });
    schedule();
}

/// Ends the running program with `outcome`; never returns.
pub fn end_current(outcome: Outcome) -> ! {
    let me = current();
    assert!(me != JSH, "jsh cannot end");
    // Its tables are about to be freed: leave them first.
    unsafe { arch::load_cr3(process::kernel_root()) };
    let _ = finish(me, outcome);
    leave()
}

/// Called by the exception handler when a program faults.
pub fn crashed(name: &'static str, rip: u64, cr2: u64) -> ! {
    end_process(Outcome::Crashed { name, rip, cr2 })
}

/// Ends the running program with `outcome`: all its threads if it is a
/// Linux program.
pub fn end_process(outcome: Outcome) -> ! {
    if let Some(linux) = slots()[current()].space.map(|s| s.linux).filter(|&l| l != 0) {
        stop_siblings(linux, outcome);
    }
    end_current(outcome)
}

/// Frees a task's memory and records how it ended. True if jsh reported it.
fn finish(slot: usize, outcome: Outcome) -> bool {
    // It may run on another CPU: not any more, and not in its memory.
    if let Some(cpu) = table().cpu_of(slot) {
        cpus::evict(cpu);
    }
    // A Linux process (not a thread) ends: its parent hears it (SIGCHLD).
    if linux_of(slot) != 0 && !table().get(slot).thread {
        crate::lx::signal::child_ended(slot, table().get(slot).id, outcome);
    }
    let flat = crate::lx::answered_by(slot);
    let heir = crate::lx::jobs::heir(slot);
    if linux_of(slot) != 0 {
        let root = slots()[slot].space.as_ref().map_or(0, |s| s.root);
        crate::lx::ending(slot, root, !table().get(slot).thread, outcome);
        crate::lx::jobs::ending(slot, crate::lx::signal::lx_at(linux_of(slot)));
    }
    if let Some(space) = slots()[slot].space.take() {
        // Threads share their program's space: the last one frees it.
        if space.linux == 0 || crate::lx::release(space.linux) {
            process::destroy(&space);
        }
    }
    crate::lx::ended(slot);
    let t = *table().get(slot);
    if hajime::is_service(t.id) {
        // What a service started ends with it, so restarts can't pile up.
        stop_below(slot);
    }
    crate::sound::ended(t.id, outcome);
    crate::camera::ended(t.id);
    crate::netdev::ended(t.id);
    let session = crate::lx::bus::ended(t.id) && outcome == Outcome::Exited(0);
    // What it ran apart does not go on without it; and it waits for all of
    // that to end.
    for s in 1..MAX_TASKS {
        if s != slot && s != current() && live(s) && crate::lx::answered_by(s) == t.id {
            let _ = finish(s, Outcome::Stopped);
        }
    }
    if let Some(s) = table().find_live(flat).filter(|_| flat != 0) {
        table().wake(s);
    }
    crate::ui::task_ended(t.id);
    let service = hajime::ended(t.id, outcome);
    let ended = table().end_to(slot, outcome, heir);
    if ended == Ended::Kept && crate::lx::signal::reaps_children(t.parent) {
        table().release(slot);
    }
    // The search comes and goes with a key: nothing to tell.
    let search = t.name() == "find" && outcome == Outcome::Exited(0);
    if ended == Ended::Report && !service && !session && !search {
        let mut out = ProgramOut;
        let _ = write!(out, "[{}] {} ", t.id, t.name());
        let _ = match outcome {
            Outcome::Exited(0) => sayln!(out, "done"),
            Outcome::Exited(code) => sayln!(out, "exited with code {}", code),
            Outcome::Crashed { name, rip, cr2 } if name == "page fault" => {
                sayln!(out, "crashed: page fault at {} (address {})", format_args!("{:#x}", rip), format_args!("{:#x}", cr2))
            }
            Outcome::Crashed { name, rip, .. } => sayln!(out, "crashed: {} at {}", tr(name), format_args!("{:#x}", rip)),
            Outcome::OutOfMemory => sayln!(out, "ran out of memory"),
            Outcome::Stopped => sayln!(out, "stopped"),
            Outcome::Killed(sig) => sayln!(out, "killed by signal {}", sig),
        };
        return true;
    }
    false
}

pub enum StopError {
    NoSuchTask,
    Jsh,
}

/// Stops the task `id` (not the running one) and every task it started.
pub fn stop(id: u32) -> Result<(), StopError> {
    if id == 0 {
        return Err(StopError::Jsh);
    }
    let slot = table().find_live(id).filter(|&s| s != current()).ok_or(StopError::NoSuchTask)?;
    // Its descendants first, so a program that keeps starting copies of
    // itself can't refill the table.
    stop_below(slot);
    let t = *table().get(slot);
    if !finish(slot, Outcome::Stopped) && t.parent != current() {
        let _ = sayln!(ProgramOut, "[{}] {} stopped", t.id, t.name());
    }
    Ok(())
}

/// The group of the live task `id` (the task jsh started it under).
pub fn group_of(id: u32) -> Option<u32> {
    table().find_live(id).map(|s| table().get(s).group)
}

/// Task `id` is one of `group` from now on.
pub fn set_group(id: u32, group: u32) {
    if let Some(slot) = table().find_live(id) {
        table().set_group(slot, group);
    }
}

/// Stops every task `slot` started (and what they started), each before
/// its parent.
fn stop_below(slot: usize) {
    let mut below = [0; MAX_TASKS];
    let n = table().descendants(slot, &mut below);
    for &s in &below[..n] {
        // The running task may be below (a Linux child killing its
        // parent): it ends by itself, after.
        if s != current() {
            let _ = finish(s, Outcome::Stopped);
        }
    }
}

/// The tasks in use, by slot, those ended and not waited for too.
pub fn tasks() -> impl Iterator<Item = (usize, &'static Task)> {
    table().used()
}

/// The memory of the task in `slot` (None: jsh, or it ended).
pub fn space_of(slot: usize) -> Option<&'static Space> {
    slots()[slot].space.as_ref()
}

/// How many tasks want the CPU, and how many were ever started.
pub fn running() -> usize {
    tasks().filter(|(_, t)| t.state == State::Ready).count()
}

pub fn started() -> u32 {
    table().started()
}

/// Lists the tasks: id, what it is doing, name.
pub fn list(out: &mut impl Write) {
    let (task, state) = (t!("task"), t!("state   "));
    let (a, b) = (task.chars().count(), state.chars().count());
    let _ = writeln!(out, "{}  {}  {}", task, state, t!("program"));
    for (slot, t) in table().used() {
        let state = match t.state {
            State::Ready if table().cpu_of(slot).is_some() => t!("running"),
            State::Ready => t!("ready"),
            State::Blocked(w) if w.until.is_some() => t!("sleeping"),
            State::Blocked(w) if w.task.is_some() || w.child.is_some() => t!("waiting"),
            State::Blocked(_) => t!("blocked"),
            State::Ended(_) => t!("ended"),
            State::Free => continue,
        };
        let _ = writeln!(out, "{:>a$}  {:<b$}  {}", t.id, state, t.name());
    }
}

/// Tasks there can be, jsh too.
pub fn most() -> usize {
    table().most
}

/// Takes every task's kernel stack, then starts the clock. Call once,
/// after `process::init` and the IDT.
pub fn init() {
    // All now: later the never-used memory they need may all be handed out.
    // An eighth of the memory at most, or a PC with little has none left.
    let most = (process::frames().total_count() / (8 * KSTACK_PAGES)).clamp(64, MAX_TASKS as u64) as usize;
    table().most = most;
    for s in slots()[..most].iter_mut() {
        s.fpu = process::zeroed_frame().expect("no memory for tasks' registers");
    }
    for s in slots()[1..most].iter_mut() {
        s.kstack = process::frames().alloc_contiguous(KSTACK_PAGES).expect("no memory for task stacks");
    }
    // The identity map is every space's (PDPT[0]): one change for all.
    let mut tables = jinxed::memory::paging::PageTables::from_root(arch::cr3());
    for guard in slots()[1..most].iter().map(|s| s.kstack).chain(gdt::guards()) {
        tables.unmap(&mut process::Identity, guard);
    }
    // SAFETY: drops the old translations of the guard pages.
    unsafe { arch::load_cr3(arch::cr3()) };
    let rest = cpus::stack(0).expect("no memory for the first CPU's stack");
    // SAFETY: a stack of its own, and nobody else runs yet.
    unsafe { (*addr_of_mut!(RESTING))[0] = switch::stack_for(rest, idle) };
    cputime::start();
}
