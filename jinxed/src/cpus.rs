//! Several CPUs. Programs run on all of them at the same time; jinxed itself
//! on one at a time. Everything in jinxed was written for one CPU whose
//! timer does not interrupt it, and that stays true: there is one lock, taken
//! at every way in from a program or an interrupt (`enter`) and given back at
//! every way out, by a task that starts (`jinxed_unlock`) and before a CPU
//! with nothing to do sleeps (`rest`). It belongs to the CPU, not to the
//! task: a switch from one task to another keeps it.
//!
//! CPU 0 is the one the machine started on. It has the devices' interrupts,
//! the clock and jsh. The others have a timer for the turns of their tasks.
//!
//! What one CPU asks another (`ask`) is answered without the lock, as the one
//! that asks has it: to forget translations (page tables another thread
//! changed), or to leave a task that was ended.
//!
//! shortcut: calls and faults of all programs go one after the other; split
//! the lock when programs that call jinxed most of the time matter.

use core::fmt::Write;
use core::panic::Location;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

use jinxed::memory::paging::{PageTables, NO_EXEC};
use jinxed::memory::PAGE;

pub use jinxed::acpi::platform::MAX_CPUS;

use crate::arch::{self, apic, clock, gdt, idt, intr, irq, mce, syscall64, user, wake};
use crate::{power, process, sched};

/// The turn a CPU's timer ends, and a call from another CPU.
const TURN: u8 = 0xF0;
const CALL: u8 = 0xF1;
/// To the APIC: an interrupt that cannot be shut out.
const NMI: u32 = 0x4400;

/// The lock: first come, first served, or a CPU whose programs call all the
/// time would keep the others (and the clock) out. But one that does not take
/// it at once when it could (`PASS_US`) is passed over: a virtual CPU may not
/// run for a while, and all would stand still each time.
static NEXT: AtomicU64 = AtomicU64::new(1);
/// The number of each CPU that waits for it (0: it does not).
static WAITS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
const PASS_US: u64 = 20;
/// How many times it was taken.
static SERVED: AtomicU32 = AtomicU32::new(0);
/// The CPU that has it. The boot does.
static OWNER: AtomicUsize = AtomicUsize::new(0);
const NOBODY: usize = usize::MAX;

/// The CPUs that work, and those that sleep as they have nothing to do.
static ONLINE: AtomicU64 = AtomicU64::new(1);
static IDLE: AtomicU64 = AtomicU64::new(0);

/// What is asked of each CPU; it clears the bits once it is done.
static ASKED: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// Forget the translations.
const FLUSH: u32 = 1;
/// Leave the page tables, and then the task (`GONE`).
const LEAVE: u32 = 2;

/// The task it runs was ended by another CPU: it must never go on with it.
static GONE: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
/// Something for its task to look at: a signal, or that it may not run there.
static POKED: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
/// The page tables each has loaded.
static ROOTS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// Its cycle counter when it last came into jinxed, before the lock.
static CAME: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// The number of its local APIC.
static IDS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

/// The CPU this runs on. It may be another one after a switch.
pub fn me() -> usize {
    gdt::cpu()
}

/// The CPUs that work, a bit each.
pub fn online() -> u64 {
    ONLINE.load(Relaxed)
}

pub fn count() -> usize {
    online().count_ones() as usize
}

fn each(mut cpus: u64) -> impl Iterator<Item = usize> {
    core::iter::from_fn(move || {
        let c = cpus.trailing_zeros() as usize;
        cpus &= cpus.wrapping_sub(1);
        (c < MAX_CPUS).then_some(c)
    })
}

/// jinxed runs on this CPU while this is held. (Taken by an interrupt that
/// came while jinxed let some in, it does nothing.)
pub struct Kernel(bool);

/// At each way in, before anything that is not this CPU's own.
#[track_caller]
pub fn enter() -> Kernel {
    CAME[me()].store(crate::rng::tsc(), Relaxed);
    Kernel(acquire())
}

/// When this CPU came in: what followed until it had the lock is jinxed's
/// time, not the program's.
pub fn came() -> u64 {
    CAME[me()].load(Relaxed)
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if self.0 {
            release();
        }
    }
}

/// Does this CPU have the lock?
pub fn mine() -> bool {
    OWNER.load(Relaxed) == me()
}

/// False if this CPU has it already.
#[track_caller]
fn acquire() -> bool {
    let me = me();
    if mine() {
        return false;
    }
    WHERE[me].store(Location::caller() as *const _ as usize, Relaxed);
    let ticket = NEXT.fetch_add(1, Relaxed);
    WAITS[me].store(ticket, Relaxed);
    let (start, first) = (crate::rng::tsc(), SERVED.load(Relaxed));
    // When it last went to another, and how many times it was taken by then.
    let mut moved = (start, first);
    // Since when nobody has it, though others came before.
    let mut left = None;
    loop {
        let now = crate::rng::tsc();
        if OWNER.load(Relaxed) == NOBODY {
            let since = *left.get_or_insert(now);
            let next = !each(online()).any(|c| c != me && (1..ticket).contains(&WAITS[c].load(Relaxed)));
            if (next || now.wrapping_sub(since) > clock::khz() * PASS_US / 1000) && OWNER.compare_exchange(NOBODY, me, Acquire, Relaxed).is_ok() {
                break;
            }
        } else {
            left = None;
        }
        // The one that has the lock may wait for this CPU.
        answer();
        let taken = SERVED.load(Relaxed);
        if taken != moved.1 {
            moved = (now, taken);
        }
        let ms = |since: u64| now.wrapping_sub(since) / clock::khz();
        if !TOLD.load(Relaxed) && (ms(moved.0) > STALL_MS || ms(start) > STARVED_MS) {
            explain(format_args!("CPU {me} waits for jinxed's lock since {} ms, it was taken {} times meanwhile", ms(start), taken.wrapping_sub(first)));
        }
        core::hint::spin_loop();
    }
    WAITS[me].store(0, Relaxed);
    SERVED.fetch_add(1, Relaxed);
    if GONE[me].swap(false, Relaxed) {
        sched::leave();
    }
    true
}

fn release() {
    let me = me();
    let wake = sched::to_wake(IDLE.load(Relaxed));
    IDLE.fetch_and(!wake, Relaxed);
    each(wake).filter(|&c| c != me).for_each(call);
    OWNER.store(NOBODY, Release);
}

/// The way out of a task that starts, which holds no `Kernel`.
#[no_mangle]
extern "C" fn jinxed_unlock() {
    release();
}

/// Lets the interrupts and the other CPUs that wait have their turn. Others'
/// calls run meanwhile: as at a switch, nothing may be left half done.
#[track_caller]
pub fn breathe() {
    release();
    irq::window();
    acquire();
    irq::due();
}

/// Nothing to run on this CPU: sleeps until an interrupt, without the lock.
pub fn rest() {
    let me = me();
    if me != 0 {
        if ALONE.load(Relaxed) {
            stop_here();
        }
        apic::turns(false);
    }
    // A wait that ends before the next tick. On the first CPU only where its
    // timer does not give the ticks.
    // shortcut: only a CPU that rests does this; while all are busy, waits
    // end with the ticks.
    let rings = (me != 0 || !intr::by_apic()) && sched::wakes_in().is_some_and(|ns| apic::ring(TURN, ns));
    IDLE.fetch_or(1 << me, Relaxed);
    release();
    irq::wait();
    acquire();
    irq::due();
    IDLE.fetch_and(!(1 << me), Relaxed);
    if rings {
        sched::wake_sleepers();
    }
    if me != 0 {
        apic::turns(true);
    } else if rings {
        apic::turns(false);
    }
}

fn call(cpu: usize) {
    apic::send(IDS[cpu].load(Relaxed), CALL as u32);
}

/// Does what is asked of this CPU. Never needs the lock.
fn answer() {
    let me = me();
    let asked = ASKED[me].load(Acquire);
    if asked == 0 {
        return;
    }
    // SAFETY: the kernel's tables have all that jinxed runs in; or the same
    // ones again.
    unsafe { arch::load_cr3(if asked & LEAVE != 0 { process::kernel_root() } else { arch::cr3() }) };
    ASKED[me].fetch_and(!asked, Release);
}

/// `what` of the CPUs `cpus`, and waits until all did it. They are in a
/// program, asleep, or wait for the lock: all answer at once.
fn ask(cpus: u64, what: u32) {
    let cpus = cpus & online() & !(1 << me());
    for c in each(cpus) {
        ASKED[c].fetch_or(what, SeqCst);
        call(c);
    }
    for c in each(cpus) {
        // Going on without it would let a program write in memory that is
        // another's by now. (Long: a virtual CPU may not run for a while.)
        assert!(clock::until_us(10_000_000, || ASKED[c].load(Acquire) & what == 0), "CPU {c} does not answer");
    }
}

/// This CPU has the tables at `root` from now on.
pub fn loaded(root: u64) {
    ROOTS[me()].store(root, Relaxed);
}

/// The mappings of the page tables at `root` changed: no CPU goes on with
/// what it knew of them. Before a frame that was mapped is used again.
pub fn flush(root: u64) {
    if arch::cr3() == root {
        // SAFETY: the same tables again.
        unsafe { arch::load_cr3(root) };
    }
    ask(with(root), FLUSH);
}

/// The same when only the page at `page` changed.
pub fn flush_page(root: u64, page: u64) {
    arch::invlpg(page);
    ask(with(root), FLUSH);
}

/// The CPUs that have the page tables at `root` loaded.
fn with(root: u64) -> u64 {
    each(online()).filter(|&c| ROOTS[c].load(Relaxed) == root).fold(0, |m, c| m | 1 << c)
}

/// The same for all page tables: jinxed's part is in each of them.
pub fn flush_all() {
    // SAFETY: as above.
    unsafe { arch::load_cr3(arch::cr3()) };
    ask(online(), FLUSH);
}

/// `cpu` runs a task that is being ended: once this returns it is out of its
/// memory, and it leaves the task as soon as it has the lock.
pub fn evict(cpu: usize) {
    if cpu != me() {
        GONE[cpu].store(true, Relaxed);
        ask(1 << cpu, LEAVE);
    }
}

/// The task `cpu` runs looks at its signals, and at where it may run.
pub fn poke(cpu: usize) {
    if cpu != me() {
        POKED[cpu].store(true, Relaxed);
        call(cpu);
    }
}

/// Another CPU called.
#[no_mangle]
extern "C" fn jinxed_irq_call(regs: &mut syscall64::Regs) {
    apic::eoi();
    answer();
    let me = me();
    // One that sleeps looks for work now; the rest is for a program.
    if regs.cs & 3 == 3 && (POKED[me].swap(false, Relaxed) || GONE[me].load(Relaxed)) {
        let _kernel = enter();
        sched::on_poke();
        crate::lx::signal::deliver(regs, None);
    }
}

/// A turn is over, on a CPU that is not the first.
#[no_mangle]
extern "C" fn jinxed_irq_turn(regs: &mut syscall64::Regs) {
    apic::eoi();
    if regs.cs & 3 == 3 {
        let _kernel = enter();
        crate::rng::stir(0, false);
        sched::on_turn();
        crate::lx::signal::deliver(regs, None);
    }
}

// When nothing goes on.

/// One CPU has jinxed's lock for longer than this, or a task waits for a CPU
/// while none changes its task: that is told, once in each start.
pub const STALL_MS: u64 = 5000;
/// The same for a CPU that does not get the lock though others do.
const STARVED_MS: u64 = 60_000;
static TOLD: AtomicBool = AtomicBool::new(false);
/// Where in jinxed each CPU last took the lock, or waits for it (a
/// `Location`), and where an interrupt that cannot be shut out found it.
static WHERE: [AtomicUsize; MAX_CPUS] = [const { AtomicUsize::new(0) }; MAX_CPUS];
static FOUND: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
const LOOK: u64 = 1;

/// A non-maskable interrupt found this CPU at `rip`: did `explain` send it?
pub fn found(rip: u64) -> bool {
    FOUND[me()].compare_exchange(LOOK, rip, Relaxed, Relaxed).is_ok()
}

/// Says why nothing goes on: who has the lock, what each CPU does, and who
/// could run. Without the lock, as it may never come back: what it reads and
/// writes may change meanwhile, so the text can be wrong, but nothing else.
pub fn explain(what: core::fmt::Arguments) {
    if TOLD.swap(true, Relaxed) {
        return;
    }
    let me = me();
    for c in each(online() & !(1 << me)) {
        FOUND[c].store(LOOK, Relaxed);
        apic::send(IDS[c].load(Relaxed), NMI);
    }
    clock::until_us(500_000, || each(online() & !(1 << me)).all(|c| FOUND[c].load(Relaxed) != LOOK));
    let mut out = crate::serial::Serial;
    let _ = writeln!(out, "stall: {what}");
    let owner = OWNER.load(Relaxed);
    for c in each(online()) {
        let _ = write!(out, "stall: CPU {c}{}", if c == owner { " has the lock" } else if IDLE.load(Relaxed) >> c & 1 != 0 { " sleeps" } else { "" });
        let at = WHERE[c].load(Relaxed) as *const Location<'static>;
        // SAFETY: null, or one `acquire` stored; they are there for good.
        if let Some(at) = unsafe { at.as_ref() } {
            let _ = write!(out, ", came in at {}:{}", at.file(), at.line());
        }
        let _ = match FOUND[c].load(Relaxed) {
            _ if c == me => write!(out, ", tells this"),
            LOOK => write!(out, ", does not answer"),
            rip => write!(out, ", is at {rip:#x}"),
        };
        let _ = writeln!(out, ", asked {:#x}, {}", ASKED[c].load(Relaxed), sched::doing(c));
    }
    sched::tell_ready(&mut out);
}

// Starting them.

/// What a CPU needs before it can run: a page that must not be written to,
/// its stack while it runs no task, the one for faults, and its tables.
const STACK_PAGES: u64 = 16;
const FAULT_PAGES: u64 = 4;
/// Where that is, for each (0: not taken yet).
static MEMORY: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// The CPU being started, and the last one that came up.
static STARTING: AtomicUsize = AtomicUsize::new(0);
static UP: AtomicUsize = AtomicUsize::new(0);
/// The first CPU's cycle counter, while it waits for one that starts.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The memory of CPU `cpu`, kept for good: it is started again after a sleep.
fn memory(cpu: usize) -> Option<u64> {
    let at = MEMORY[cpu].load(Relaxed);
    if at != 0 {
        return Some(at);
    }
    let at = process::frames().alloc_contiguous(STACK_PAGES + FAULT_PAGES + 1)?;
    // As below a task's stack (`sched::init`).
    PageTables::from_root(process::kernel_root()).unmap(&mut process::Identity, at);
    flush_all();
    MEMORY[cpu].store(at, Relaxed);
    Some(at)
}

/// The top of the stack `cpu` has while it runs no task.
pub fn stack(cpu: usize) -> Option<u64> {
    memory(cpu).map(|at| at + STACK_PAGES * PAGE)
}

/// To a CPU, for `apic::send`: be as after a reset, until it is told where to
/// start.
const INIT: u32 = 0x4500;

/// Starts the CPU with the local APIC `id` as `cpu`. Whether it came up.
fn start(cpu: usize, id: u32, page: u64) -> bool {
    const STARTUP: u32 = 0x4600;
    let Some(top) = stack(cpu) else { return false };
    gdt::give(cpu, top + FAULT_PAGES * PAGE);
    IDS[cpu].store(id, Relaxed);
    STARTING.store(cpu, Relaxed);
    let came_up = || {
        COUNTER.store(crate::rng::tsc(), Relaxed);
        UP.load(Acquire) == cpu
    };
    UP.store(0, Relaxed);
    // SAFETY: `page` is nobody else's, and no CPU is being started or woken.
    // Its stack is its own; 8 off, as after a call.
    unsafe { wake::prepare(page, first_steps as *const () as u64, top - 8) };
    wake::run_page(page, 0);
    // As Intel's manual says: INIT, 10 ms, "start here" twice.
    apic::send(id, INIT);
    clock::delay_us(10_000);
    let up = (0..2).any(|k| {
        apic::send(id, STARTUP | (page / PAGE) as u32);
        clock::until_us(if k == 0 { 1_000 } else { 500_000 }, came_up)
    });
    if !up {
        // It may come late: not into what is in the page by then.
        apic::send(id, INIT);
        clock::delay_us(10_000);
    }
    wake::run_page(page, NO_EXEC);
    if !up {
        return false;
    }
    ONLINE.fetch_or(1 << cpu, Relaxed);
    sched::cpus(online());
    true
}

/// A CPU starts here, with jinxed's page tables, on its own stack.
extern "C" fn first_steps() -> ! {
    let cpu = STARTING.load(Relaxed);
    // Before anything asks which CPU this is.
    gdt::init(cpu);
    loaded(arch::cr3());
    syscall64::init();
    user::init();
    idt::here();
    arch::write_combining();
    apic::join(TURN);
    // The counters go on together, or a program that moves would see time go
    // back: a sleep stops them. (Not for less than what the message takes.)
    let first = COUNTER.load(Relaxed);
    if first.abs_diff(crate::rng::tsc()) > clock::khz() {
        // SAFETY: a value the first CPU's had just now.
        unsafe { arch::wrmsr(arch::TSC, first) };
    }
    UP.store(cpu, Release);
    acquire();
    mce::init(&mut crate::serial::Serial);
    crate::cputime::joined();
    sched::idle()
}

/// Starts all CPUs the machine has, once at boot. How many it has, and how
/// many run now.
pub fn begin() -> (usize, usize) {
    let platform = intr::platform();
    let all = platform.cpus.ids();
    idt::set_handler(TURN, irq::turn_stub());
    if !intr::by_apic() && apic::callable().is_some() {
        apic::measure();
    }
    let Some(page) = wake::page(power::ram()).filter(|_| all.len() > 1) else { return (all.len().max(1), 1) };
    let Some(own) = apic::callable() else { return (all.len(), 1) };
    idt::set_handler(CALL, irq::call_stub());
    IDS[0].store(own, Relaxed);
    let mut cpu = 1;
    for &id in all.iter().filter(|&&id| id != own) {
        if cpu < MAX_CPUS && apic::reaches(id) && start(cpu, id, page) {
            cpu += 1;
        }
    }
    (all.len(), count())
}

/// The others are to stop, once they have left their tasks.
static ALONE: AtomicBool = AtomicBool::new(false);

fn stop_here() -> ! {
    // The time it slept is counted up to now.
    crate::cputime::switch();
    ONLINE.fetch_and(!(1 << me()), Relaxed);
    release();
    // SAFETY: what this CPU's caches hold goes to the memory, before a sleep.
    unsafe { core::arch::asm!("wbinvd", options(nostack)) };
    arch::halt()
}

/// For jsh, before a sleep or the end: the tasks move to the first CPU, and
/// the others stop. Which ones there were, for `again`; None if one goes on.
pub fn alone() -> Option<u64> {
    let were = online();
    sched::cpus(1);
    ALONE.store(true, Relaxed);
    for c in each(were & !1) {
        POKED[c].store(true, Relaxed);
        call(c);
    }
    let stopped = clock::until_us(2_000_000, || {
        breathe();
        online() == 1
    });
    ALONE.store(false, Relaxed);
    if !stopped {
        sched::cpus(online());
        again(were & !online());
        return None;
    }
    Some(were)
}

/// The machine woke: the firmware may have started the CPUs `were` for itself
/// and not waited for them (SeaBIOS). One was seen to spin in its code, which
/// made all else slow: they do nothing until `again`.
pub fn reset(were: u64) {
    if apic::callable().is_some() {
        each(were & !1).for_each(|c| apic::send(IDS[c].load(Relaxed), INIT));
    }
}

/// Starts the CPUs `were` again. One that does not come up stays out, and
/// its tasks go on elsewhere.
pub fn again(were: u64) {
    let Some(page) = wake::page(power::ram()).filter(|_| were & !1 != 0) else { return };
    if apic::callable().is_none() {
        return;
    }
    for c in each(were & !1) {
        if !start(c, IDS[c].load(Relaxed), page) {
            crate::serial::write_str("cpu: one did not come back\n");
        }
        // Each takes 10 ms: the clock goes on between.
        breathe();
    }
}

/// The CPU that stops all others, in a panic or before a reset.
static STOPPER: AtomicUsize = AtomicUsize::new(NOBODY);

/// Stops the others at once, wherever they are.
pub fn stop_others() {
    let me = me();
    if let Err(other) = STOPPER.compare_exchange(NOBODY, me, SeqCst, SeqCst) {
        if other != me {
            arch::halt();
        }
        return;
    }
    each(online() & !(1 << me)).for_each(|c| apic::send(IDS[c].load(Relaxed), NMI));
    if count() > 1 {
        clock::delay_us(1000);
    }
}

/// A non-maskable interrupt came: one of `stop_others`?
pub fn stopped() -> bool {
    !matches!(STOPPER.load(Relaxed), NOBODY) && STOPPER.load(Relaxed) != me()
}
