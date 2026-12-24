//! Whose time the CPU's is: a task's own code, jinxed working for it, or
//! nobody's. Counted with the CPU's cycle counter each time the running
//! code changes, since a tick of the clock is far longer than most turns.

use core::ptr::addr_of_mut;

use jinxed::linux::procfs::Load;
use jinxed::tasks::MAX_TASKS;

use crate::sched;

/// CPU time in ns: a task's own code, jinxed for it, and the same for its
/// children that ended.
pub type Spent = [u64; 4];

struct Clock {
    spent: [Spent; MAX_TASKS],
    /// All tasks' together, ended ones too, and nobody's.
    total: [u64; 2],
    idle: u64,
    /// The counter when jinxed's clock started, and when time was last given
    /// to someone.
    start: u64,
    last: u64,
    /// Cycles in a ms (0: not known yet).
    rate: u64,
    switches: u64,
    load: Load,
}

static mut CLOCK: Clock =
    Clock { spent: [[0; 4]; MAX_TASKS], total: [0; 2], idle: 0, start: 0, last: 0, rate: 0, switches: 0, load: Load([0; 3]) };

fn clock() -> &'static mut Clock {
    // SAFETY: jinxed runs one thing at a time, with interrupts off.
    unsafe { &mut *addr_of_mut!(CLOCK) }
}

impl Clock {
    /// The ns since the last call.
    fn lap(&mut self) -> u64 {
        let now = crate::rng::tsc();
        // Never past what the multiplication holds (an hour and more).
        let cycles = now.saturating_sub(self.last).min(1 << 44);
        self.last = now;
        (cycles * 1_000_000).checked_div(self.rate).unwrap_or(0)
    }

    /// The time since the last call was `slot`'s: spent in jinxed, or not.
    fn charge(&mut self, slot: usize, jinxed: bool) {
        let ns = self.lap();
        self.spent[slot][jinxed as usize] += ns;
        self.total[jinxed as usize] += ns;
    }
}

/// jinxed's clock starts ticking.
pub fn start() {
    let now = crate::rng::tsc();
    (clock().start, clock().last) = (now, now);
}

/// A tick of the clock, at `ms`.
pub fn tick(ms: u64) {
    let c = clock();
    c.rate = crate::rng::tsc().saturating_sub(c.start) / ms.max(1);
    if ms % Load::EVERY_MS == 0 {
        c.load.look(sched::running() as u64);
    }
}

/// jinxed works for the running task while this is held.
pub struct Jinxed;

/// The running program called jinxed, or was interrupted.
pub fn enter() -> Jinxed {
    clock().charge(sched::current_slot(), false);
    Jinxed
}

impl Drop for Jinxed {
    fn drop(&mut self) {
        clock().charge(sched::current_slot(), true);
    }
}

/// Another task runs from now on.
pub fn switched(from: usize) {
    clock().charge(from, true);
    clock().switches += 1;
}

/// Nothing to run: `sleep` waits for an interrupt, on nobody's time.
pub fn idle(sleep: impl FnOnce()) {
    clock().charge(sched::current_slot(), true);
    sleep();
    clock().idle += clock().lap();
}

/// A new task in `slot`.
pub fn fresh(slot: usize) {
    clock().spent[slot] = [0; 4];
}

/// The task in `slot` ended. A thread's time stays with its program, a
/// program's goes to the one that started it.
pub fn ended(slot: usize, parent: usize, thread: bool) {
    if slot == sched::current_slot() {
        clock().charge(slot, true);
    }
    let its = clock().spent[slot];
    let to = &mut clock().spent[parent];
    if thread {
        (to[0], to[1]) = (to[0] + its[0], to[1] + its[1]);
    } else {
        (to[2], to[3]) = (to[2] + its[0] + its[2], to[3] + its[1] + its[3]);
    }
}

/// What the task in `slot` has used.
pub fn of(slot: usize) -> Spent {
    if slot == sched::current_slot() {
        clock().charge(slot, true);
    }
    clock().spent[slot]
}

/// CPU time in ns of all programs, of jinxed for them, and of nobody; and
/// the changes of task.
pub fn machine() -> ([u64; 2], u64, u64) {
    let c = clock();
    (c.total, c.idle, c.switches)
}

pub fn load() -> &'static Load {
    &clock().load
}

/// The CPU's speed, by its counter.
pub fn khz() -> u64 {
    clock().rate
}
