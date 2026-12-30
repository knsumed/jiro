//! Whose time the CPU's is: a task's own code, jinxed working for it, or
//! nobody's. Counted with the CPU's cycle counter each time the running
//! code changes, since a tick of the clock is far longer than most turns.

use core::ptr::addr_of_mut;

use jinxed::linux::procfs::Load;
use jinxed::tasks::MAX_TASKS;

use crate::cpus::{self, MAX_CPUS};
use crate::rng::tsc;
use crate::sched;

/// CPU time in ns: a task's own code, and jinxed for it.
pub type Spent = [u64; 2];

struct Clock {
    spent: [Spent; MAX_TASKS],
    /// On each CPU: all tasks' together, ended ones too, and nobody's.
    total: [Spent; MAX_CPUS],
    idle: [u64; MAX_CPUS],
    /// Each CPU's counter when its time was last given to someone; and the
    /// first one's when jinxed's clock started.
    last: [u64; MAX_CPUS],
    start: u64,
    /// Cycles in a ms (0: not known yet).
    rate: u64,
    switches: u64,
    load: Load,
    /// When it is looked at next.
    look: u64,
}

static mut CLOCK: Clock = Clock {
    spent: [[0; 2]; MAX_TASKS],
    total: [[0; 2]; MAX_CPUS],
    idle: [0; MAX_CPUS],
    last: [0; MAX_CPUS],
    start: 0,
    rate: 0,
    switches: 0,
    load: Load([0; 3]),
    look: 0,
};

fn clock() -> &'static mut Clock {
    // SAFETY: jinxed runs one thing at a time, with interrupts off.
    unsafe { &mut *addr_of_mut!(CLOCK) }
}

impl Clock {
    fn ns(&self, cycles: u64) -> u64 {
        // A CPU may sleep for days: more than 64 bits on the way.
        (cycles as u128 * 1_000_000).checked_div(self.rate as u128).unwrap_or(0) as u64
    }

    /// The time on this CPU since the last call, until its counter was at
    /// `now`, was that of the task it runs: spent in jinxed, or not.
    fn charge(&mut self, jinxed: bool, now: u64) {
        let cpu = cpus::me();
        let ns = self.ns(now.saturating_sub(self.last[cpu]));
        self.last[cpu] = now;
        match sched::running_here() {
            None => self.idle[cpu] += ns,
            Some(slot) => {
                self.spent[slot][jinxed as usize] += ns;
                self.total[cpu][jinxed as usize] += ns;
            }
        }
    }
}

/// jinxed's clock starts ticking.
pub fn start() {
    let now = tsc();
    (clock().start, clock().last[0]) = (now, now);
}

/// This CPU runs from now on.
pub fn joined() {
    clock().last[cpus::me()] = tsc();
}

/// A tick of the clock, at `ms`.
pub fn tick(ms: u64) {
    let c = clock();
    c.rate = tsc().saturating_sub(c.start) / ms.max(1);
    // (Not `ms % EVERY_MS == 0`: ticks that came late count as one.)
    if ms >= c.look {
        c.look = (ms / Load::EVERY_MS + 1) * Load::EVERY_MS;
        c.load.look(sched::running() as u64);
    }
}

/// jinxed works for the running task while this is held.
pub struct Jinxed;

/// The running program called jinxed, or was interrupted. (What it waited
/// for the other CPUs then is jinxed's time.)
pub fn enter() -> Jinxed {
    clock().charge(false, cpus::came());
    Jinxed
}

impl Drop for Jinxed {
    fn drop(&mut self) {
        clock().charge(true, tsc());
    }
}

/// Another task runs on this CPU from now on, or none.
pub fn switch() {
    clock().charge(true, tsc());
    clock().switches += 1;
}

/// A new task in `slot`.
pub fn fresh(slot: usize) {
    clock().spent[slot] = [0; 2];
}

/// What the task in `slot` has used (one that runs on another CPU: until its
/// last call or turn).
pub fn of(slot: usize) -> Spent {
    if sched::running_here() == Some(slot) {
        clock().charge(true, tsc());
    }
    clock().spent[slot]
}

/// CPU time in ns on `cpu` of all programs, of jinxed for them, and of nobody
/// (one that has slept for long, too: it counts that once it wakes).
pub fn machine(cpu: usize) -> (Spent, u64) {
    let c = clock();
    let asleep = if sched::idle_on(cpu) { c.ns(tsc().saturating_sub(c.last[cpu])) } else { 0 };
    (c.total[cpu], c.idle[cpu] + asleep)
}

/// The changes of task.
pub fn switches() -> u64 {
    clock().switches
}

pub fn load() -> &'static Load {
    &clock().load
}

/// The CPU's speed, by its counter.
pub fn khz() -> u64 {
    clock().rate
}
