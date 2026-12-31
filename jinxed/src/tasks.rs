//! The task table: which programs exist, which can run, who waits for whom.
//!
//! Pure bookkeeping, tested on the host. Switching stacks and address spaces
//! is the scheduler's job (`sched.rs` in the jinxed binary).
//!
//! Slot 0 is jsh, the kernel's own task; it never ends. A task's id is
//! never reused, so `wait 3` or `stop 3` can't reach a later program that
//! happens to get the same slot.

pub const MAX_TASKS: usize = 1024;

/// A set of task slots (who waits on a pipe, a socket...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slots([u64; MAX_TASKS / 64]);

impl Slots {
    pub const EMPTY: Slots = Slots([0; MAX_TASKS / 64]);

    pub fn add(&mut self, slot: usize) {
        if slot < MAX_TASKS {
            self.0[slot / 64] |= 1 << (slot % 64);
        }
    }

    pub fn remove(&mut self, slot: usize) {
        if slot < MAX_TASKS {
            self.0[slot / 64] &= !(1 << (slot % 64));
        }
    }

    pub fn has(&self, slot: usize) -> bool {
        slot < MAX_TASKS && self.0[slot / 64] & (1 << (slot % 64)) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }

    /// The slots in the set, lowest first.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_TASKS).filter(|&s| self.has(s))
    }
}
/// The slot of jsh.
pub const JSH: usize = 0;
/// The number Linux programs know jsh by, their `init`: no task has it.
pub const INIT: u32 = 1;
pub const NAME_MAX: usize = 32;

/// How a task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Exited(i64),
    Crashed { name: &'static str, rip: u64, cr2: u64 },
    OutOfMemory,
    Stopped,
    /// A Linux program ended by a signal (SIGTERM, SIGKILL...).
    Killed(u32),
}

impl Outcome {
    /// What `wait` gives a program: the exit code, or -2 when the task did
    /// not exit by itself.
    pub fn code(&self) -> i64 {
        match self {
            Outcome::Exited(c) => *c,
            _ => -2,
        }
    }
}

/// What can wake a blocked task (any of them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wake {
    /// A key was pressed (jsh only).
    pub key: bool,
    /// A program printed something (jsh only: it redraws the prompt).
    pub output: bool,
    /// The clock reached this time, in milliseconds.
    pub until: Option<u64>,
    /// The task with this id ended (`wait`: the sleeper gets its outcome).
    pub task: Option<u32>,
    /// A child of the task in this slot ended (a Linux `wait4`).
    pub child: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Free,
    /// Can run (the running task is Ready too).
    Ready,
    Blocked(Wake),
    /// Ended, kept until its parent waits for it.
    Ended(Outcome),
}

#[derive(Clone, Copy, Debug)]
pub struct Task {
    pub state: State,
    pub id: u32,
    pub parent: usize,
    /// Id of the task jsh started this one under (its own id if jsh
    /// started it). Kept when the task is left by its parent, so stopping
    /// that task stops everything it started.
    pub group: u32,
    /// Started by `go` (or left by its parent): jsh reports how it ends.
    pub background: bool,
    /// Outcome of the task it waited for.
    pub result: Option<Outcome>,
    /// When it started, in ms since boot (set by the scheduler).
    pub started: u64,
    /// A thread of a Linux program (its parent is the main thread): freed
    /// as soon as it ends, never reported.
    pub thread: bool,
    name: [u8; NAME_MAX],
    name_len: usize,
}

impl Task {
    const FREE: Task =
        Task { state: State::Free, id: 0, parent: JSH, group: 0, background: false, result: None, started: 0, thread: false, name: [0; NAME_MAX], name_len: 0 };

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

/// What happened to a task that just ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Tasks waiting for it got its outcome; its slot is free.
    Collected,
    /// Nobody will wait for it: jsh reports it; its slot is free.
    Report,
    /// Kept until its parent waits for it (or ends).
    Kept,
}

/// The answer to `wait_child`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitChild {
    /// The child in this slot, with this id, had ended (its slot is now
    /// free, unless it was to be kept).
    Done(usize, u32, Outcome),
    /// Children live, none has ended.
    Running,
    /// No such child.
    NoChild,
}

/// The answer to `wait`, right away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitNow {
    /// It had already ended (its slot is now free).
    Done(Outcome),
    /// The caller is now blocked until it ends.
    Blocked,
    /// No such task, or the caller itself, or jsh.
    NoSuchTask,
}

pub struct Table {
    tasks: [Task; MAX_TASKS],
    /// Slots from here on stay free: the PC has no memory for their stacks.
    pub most: usize,
    /// No slot from here on was ever used: the scheduler does not look there.
    top: usize,
    next_id: u32,
    /// Tasks that waited and can go on, and did not run since.
    woken: Slots,
    /// The last program that ran because it was its turn: the turns go on
    /// from it.
    last: usize,
    /// Of each CPU: the program that runs goes before its turn, as it was
    /// woken; the next is one whose turn it is.
    early: u64,
    owed: u64,
    /// The CPUs that run tasks.
    pub cpus: u64,
    /// The CPU (from 1) whose registers or stack hold a task, 0 for none.
    /// Also of one that ended elsewhere, until its CPU left it: its slot is
    /// taken until then.
    on: [u8; MAX_TASKS],
    /// The CPUs each task may run on.
    allowed: [u64; MAX_TASKS],
    /// A task became ready to run, and no CPU was told since.
    fresh: bool,
}

impl Default for Table {
    fn default() -> Self {
        Table::new()
    }
}

impl Table {
    pub const fn new() -> Table {
        let mut tasks = [Task::FREE; MAX_TASKS];
        tasks[JSH].state = State::Ready;
        tasks[JSH].name[0] = b'j';
        tasks[JSH].name[1] = b's';
        tasks[JSH].name[2] = b'h';
        tasks[JSH].name_len = 3;
        // jsh stays on the first CPU: its stack is the one of the boot, and
        // the devices' interrupts come there.
        let (mut on, mut allowed) = ([0; MAX_TASKS], [u64::MAX; MAX_TASKS]);
        (on[JSH], allowed[JSH]) = (1, 1);
        Table { tasks, most: MAX_TASKS, top: JSH + 1, next_id: INIT + 1, woken: Slots::EMPTY, last: JSH, early: 0, owed: 0, cpus: 1, on, allowed, fresh: false }
    }

    pub fn get(&self, slot: usize) -> &Task {
        &self.tasks[slot]
    }

    /// Takes a free slot for a new task, not yet ready to run (see
    /// `set_ready` and `release`).
    pub fn spawn(&mut self, parent: usize, name: &str, background: bool) -> Option<(usize, u32)> {
        let slot = (1..self.most).find(|&s| self.tasks[s].state == State::Free && self.on[s] == 0)?;
        let id = self.next_id;
        self.next_id += 1;
        let n = name.len().min(NAME_MAX);
        let group = if parent == JSH { id } else { self.tasks[parent].group };
        let mut t = Task { id, parent, group, background, state: State::Blocked(Wake::default()), ..Task::FREE };
        t.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        t.name_len = n;
        self.tasks[slot] = t;
        self.top = self.top.max(slot + 1);
        // As the task that starts it.
        self.allowed[slot] = if parent == JSH { u64::MAX } else { self.allowed[parent] };
        Some((slot, id))
    }

    /// Takes a free slot for a new thread of the program whose main
    /// thread is `leader`.
    pub fn spawn_thread(&mut self, leader: usize, name: &str) -> Option<(usize, u32)> {
        let (slot, id) = self.spawn(leader, name, false)?;
        self.tasks[slot].thread = true;
        Some((slot, id))
    }

    pub fn set_group(&mut self, slot: usize, group: u32) {
        self.tasks[slot].group = group;
    }

    pub fn set_name(&mut self, slot: usize, name: &str) {
        let n = name.len().min(NAME_MAX);
        self.tasks[slot].name[..n].copy_from_slice(&name.as_bytes()[..n]);
        self.tasks[slot].name_len = n;
    }

    pub fn set_started(&mut self, slot: usize, now: u64) {
        self.tasks[slot].started = now;
    }

    pub fn set_ready(&mut self, slot: usize) {
        self.tasks[slot].state = State::Ready;
        self.fresh = true;
    }

    /// Gives back a slot from `spawn` whose program could not be loaded.
    pub fn release(&mut self, slot: usize) {
        self.tasks[slot] = Task::FREE;
    }

    /// The slot holding the task with this id, if it is still there.
    pub fn find(&self, id: u32) -> Option<usize> {
        (0..self.top).find(|&s| self.tasks[s].id == id && self.tasks[s].state != State::Free)
    }

    /// A task that can be stopped: not jsh, not already ended.
    pub fn find_live(&self, id: u32) -> Option<usize> {
        self.find(id).filter(|&s| s != JSH && !matches!(self.tasks[s].state, State::Ended(_)))
    }

    /// The program (its group) that task `id` is part of, if jsh started
    /// it in the foreground (`run`, not `go`) and it still runs: the one
    /// jsh waits for.
    pub fn foreground_group(&self, id: u32) -> Option<u32> {
        let s = self.find_live(id)?;
        let g = self.tasks[s].group;
        self.find_live(g).filter(|&l| self.tasks[l].parent == JSH && !self.tasks[l].background).map(|_| g)
    }

    /// `s` can run on `cpu`, where `cur` runs now: ready, and on no other.
    fn can(&self, s: usize, cpu: usize, cur: Option<usize>) -> bool {
        self.tasks[s].state == State::Ready && (self.on[s] == 0 || Some(s) == cur) && self.allowed(s) >> cpu & 1 != 0
    }

    /// The next task `cpu` can run after `after`, in turn; `after` itself last.
    fn next_ready(&self, after: usize, cpu: usize, cur: Option<usize>) -> Option<usize> {
        (1..=self.top).map(|k| (after + k) % self.top).find(|&s| self.can(s, cpu, cur))
    }

    /// The task `cpu` runs after `cur`: jsh first (it draws the desktop and
    /// reads the mouse and keys, and sleeps when it has nothing to do),
    /// never twice in a row while others wait. Then the programs that were
    /// woken: a sound, or an answer another one waits for, does not stand
    /// in line behind those that never rest. The others in turn.
    pub fn next_task(&mut self, cpu: usize, cur: Option<usize>) -> Option<usize> {
        if self.cpus >> cpu & 1 == 0 {
            return None;
        }
        if cur != Some(JSH) && self.can(JSH, cpu, cur) {
            return Some(JSH);
        }
        let after = cur.unwrap_or(self.last);
        let woken = (1..=self.top).map(|k| (after + k) % self.top).find(|&s| s != JSH && Some(s) != cur && self.woken.has(s) && self.can(s, cpu, cur));
        let early = self.owed >> cpu & 1 == 0 && woken.is_some();
        self.early = self.early & !(1 << cpu) | (early as u64) << cpu;
        let next = if early {
            woken
        } else {
            // Past the last slot comes jsh's own: the first programs then.
            self.next_ready(self.last, cpu, cur).filter(|&s| s != JSH).or_else(|| self.next_ready(JSH, cpu, cur))
        }?;
        self.woken.remove(next);
        if !early && next != JSH {
            self.owed &= !(1 << cpu);
            self.last = next;
        }
        Some(next)
    }

    /// The program that runs on `cpu` used its slice up. One that went before
    /// its turn owes the others one, or two that wake each other would keep
    /// them out.
    pub fn slice_over(&mut self, cpu: usize) {
        self.owed |= self.early & 1 << cpu;
    }

    /// `cpu` leaves `from` for `to` (None: it has nothing to run).
    pub fn switched(&mut self, cpu: usize, from: Option<usize>, to: Option<usize>) {
        if let Some(s) = from {
            self.on[s] = 0;
            // Another CPU may go on with it.
            self.fresh |= self.tasks[s].state == State::Ready;
        }
        if let Some(s) = to {
            self.on[s] = cpu as u8 + 1;
        }
    }

    /// The CPU that runs the task in `slot`, or has still to leave it.
    pub fn cpu_of(&self, slot: usize) -> Option<usize> {
        self.on[slot].checked_sub(1).map(usize::from)
    }

    /// The tasks on a CPU now.
    pub fn on_cpus(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.top).filter(|&s| self.on[s] != 0)
    }

    /// The CPUs the task in `slot` may run on, of those there are. If all it
    /// asked for are gone (a CPU that did not come back after a sleep), any.
    pub fn allowed(&self, slot: usize) -> u64 {
        match self.allowed[slot] & self.cpus {
            0 => self.cpus,
            m => m,
        }
    }

    /// False if none of `cpus` is there: nothing changes then.
    pub fn allow(&mut self, slot: usize, cpus: u64) -> bool {
        let some = cpus & self.cpus != 0;
        if some {
            self.allowed[slot] = cpus;
            self.fresh = true;
        }
        some
    }

    /// Which of the CPUs `idle` should look for work: one for each task that
    /// waits, if tasks became ready since the last call.
    pub fn to_wake(&mut self, idle: u64) -> u64 {
        if !core::mem::take(&mut self.fresh) || idle == 0 {
            return 0;
        }
        let mut left = idle;
        for s in self.waiting() {
            let can = left & self.allowed(s);
            left &= !(can & can.wrapping_neg());
            if left == 0 {
                break;
            }
        }
        idle & !left
    }

    /// The tasks that could run and are on no CPU.
    pub fn waiting(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.top).filter(|&s| self.tasks[s].state == State::Ready && self.on[s] == 0)
    }

    pub fn block(&mut self, slot: usize, wake: Wake) {
        self.tasks[slot].state = State::Blocked(wake);
        self.tasks[slot].result = None;
    }

    fn wake_if(&mut self, f: impl Fn(&Wake) -> bool) {
        for slot in 0..self.top {
            if let State::Blocked(w) = self.tasks[slot].state {
                if f(&w) {
                    self.wake(slot);
                }
            }
        }
    }

    /// Wakes `slot` if it is blocked, whatever it waits for.
    pub fn wake(&mut self, slot: usize) {
        if let State::Blocked(_) = self.tasks[slot].state {
            self.tasks[slot].state = State::Ready;
            self.woken.add(slot);
            self.fresh = true;
        }
    }

    pub fn wake_key(&mut self) {
        self.wake_if(|w| w.key);
    }

    pub fn wake_output(&mut self) {
        self.wake_if(|w| w.output);
    }

    /// The clock is now at `now` ms: sleepers whose time has come can run.
    pub fn tick(&mut self, now: u64) {
        self.wake_if(|w| w.until.is_some_and(|t| t <= now));
    }

    /// When the first sleeper's time comes, in ms.
    pub fn next_until(&self) -> Option<u64> {
        self.tasks[..self.top].iter().filter_map(|t| if let State::Blocked(w) = t.state { w.until } else { None }).min()
    }

    /// `slot` ended with `outcome`. Its waiters get the outcome; its ended
    /// children are freed and its running ones become background tasks.
    /// What it started goes to `heir` (JSH, or who takes them in: `lx::heir`),
    /// also those that ended and nobody waited for.
    pub fn end_to(&mut self, slot: usize, outcome: Outcome, heir: usize) -> Ended {
        let id = self.tasks[slot].id;
        let parent = self.tasks[slot].parent;
        let thread = self.tasks[slot].thread;
        self.tasks[slot].state = State::Ended(outcome);
        if !thread {
            self.wake_parent(parent);
        }
        let mut collected = false;
        for s in 0..self.top {
            if matches!(self.tasks[s].state, State::Blocked(w) if w.task == Some(id)) {
                self.wake(s);
                self.tasks[s].result = Some(outcome);
                collected = true;
            }
        }
        for s in 1..self.top {
            if s != slot && self.tasks[s].parent == slot && self.tasks[s].state != State::Free {
                if heir != JSH {
                    self.tasks[s].parent = heir;
                    self.wake_parent(heir);
                } else if matches!(self.tasks[s].state, State::Ended(_)) {
                    self.tasks[s] = Task::FREE;
                } else {
                    self.tasks[s].parent = JSH;
                    self.tasks[s].background = true;
                }
            }
        }
        if collected || thread {
            self.tasks[slot] = Task::FREE;
            Ended::Collected
        } else if self.tasks[slot].background {
            self.tasks[slot] = Task::FREE;
            Ended::Report
        } else {
            Ended::Kept
        }
    }

    /// The same, all going to jsh.
    #[cfg(test)]
    fn end(&mut self, slot: usize, outcome: Outcome) -> Ended {
        self.end_to(slot, outcome, JSH)
    }

    /// `slot` waits for the task `id`, one of its own children.
    pub fn wait(&mut self, slot: usize, id: u32) -> WaitNow {
        let Some(target) = self.find(id) else { return WaitNow::NoSuchTask };
        if target == slot || target == JSH || self.tasks[target].parent != slot {
            return WaitNow::NoSuchTask;
        }
        if let State::Ended(outcome) = self.tasks[target].state {
            self.tasks[target] = Task::FREE;
            return WaitNow::Done(outcome);
        }
        self.block(slot, Wake { task: Some(id), ..Wake::default() });
        WaitNow::Blocked
    }

    /// A Linux `wait4`: a child of `parent` (a main thread) that ended,
    /// among those `pick` says (by slot and id). It is let go, or stays to
    /// be waited for again (`keep`). Threads are not children.
    pub fn wait_child(&mut self, parent: usize, keep: bool, pick: &mut dyn FnMut(usize, u32) -> bool) -> WaitChild {
        let mut answer = WaitChild::NoChild;
        for s in 1..MAX_TASKS {
            let t = &self.tasks[s];
            if t.state == State::Free || t.parent != parent || t.thread || s == parent || !pick(s, t.id) {
                continue;
            }
            if let State::Ended(outcome) = t.state {
                let id = t.id;
                if !keep {
                    self.tasks[s] = Task::FREE;
                }
                return WaitChild::Done(s, id, outcome);
            }
            answer = WaitChild::Running;
        }
        answer
    }

    /// Something happened to a child of `parent`: its threads that wait for
    /// one (`Wake::child`) look again.
    pub fn wake_parent(&mut self, parent: usize) {
        self.wake_if(|w| w.child == Some(parent));
    }

    /// The live tasks started by `slot`, by its children and so on, each
    /// before its parent. If jsh started `slot`, this includes those left
    /// by their parent on the way. Returns how many were put in `out`.
    pub fn descendants(&self, slot: usize, out: &mut [usize; MAX_TASKS]) -> usize {
        let root = &self.tasks[slot];
        let group = (slot != JSH && root.group == root.id).then_some(root.id);
        let mut n = 0;
        let mut seen = 0;
        let mut parent = slot;
        loop {
            for s in 1..MAX_TASKS {
                let t = &self.tasks[s];
                let live = !matches!(t.state, State::Free | State::Ended(_));
                let left = parent == slot && t.parent == JSH && Some(t.group) == group;
                if live && s != slot && (t.parent == parent || left) && n < MAX_TASKS && !out[..n].contains(&s) {
                    out[n] = s;
                    n += 1;
                }
            }
            if seen == n {
                break;
            }
            parent = out[seen];
            seen += 1;
        }
        out[..n].reverse();
        n
    }

    /// The outcome a finished `wait` left for `slot`.
    pub fn take_result(&mut self, slot: usize) -> Option<Outcome> {
        self.tasks[slot].result.take()
    }

    /// How many tasks were ever started: the last one's id.
    pub fn started(&self) -> u32 {
        self.next_id - 1
    }

    /// Tasks in use, by slot.
    pub fn used(&self) -> impl Iterator<Item = (usize, &Task)> {
        self.tasks.iter().enumerate().filter(|(_, t)| t.state != State::Free)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(t: &mut Table, parent: usize, name: &str, background: bool) -> (usize, u32) {
        let (s, id) = t.spawn(parent, name, background).unwrap();
        t.set_ready(s);
        (s, id)
    }

    #[test]
    fn slot_sets_hold_every_slot() {
        let mut w = Slots::EMPTY;
        assert!(w.is_empty());
        for s in [0, 63, 64, 200, MAX_TASKS - 1] {
            w.add(s);
        }
        w.add(MAX_TASKS); // past the table: ignored
        assert!(w.has(64) && w.has(200) && !w.has(1) && !w.has(MAX_TASKS));
        assert_eq!(w.iter().collect::<Vec<_>>(), [0, 63, 64, 200, MAX_TASKS - 1]);
        w.remove(64);
        assert!(!w.has(64) && w.has(63), "slot 64 is not slot 0 again");
        w.remove(0);
        assert!(w.has(63));
    }

    #[test]
    fn foreground_programs_and_their_threads_and_children() {
        let mut t = Table::new();
        let (run, run_id) = ready(&mut t, JSH, "wine", false);
        let (_, thread) = t.spawn_thread(run, "wine").unwrap();
        let (child, child_id) = ready(&mut t, run, "wineserver", false);
        let (_, go_id) = ready(&mut t, JSH, "other", true);
        for id in [run_id, thread, child_id] {
            assert_eq!(t.foreground_group(id), Some(run_id));
        }
        assert_eq!(t.foreground_group(go_id), None, "a program started with go");
        assert_eq!(t.foreground_group(0), None, "jsh");
        assert_eq!(t.foreground_group(999), None, "no such task");
        t.end(run, Outcome::Exited(0));
        assert_eq!(t.foreground_group(child_id), None, "its program ended: the child is left behind");
        let _ = child;
    }

    #[test]
    fn jsh_is_there_from_the_start() {
        let t = Table::new();
        assert_eq!(t.get(JSH).name(), "jsh");
        assert_eq!(t.get(JSH).id, 0);
        assert_eq!(t.used().count(), 1);
        assert!(Table::new().spawn(JSH, "first", false).unwrap().1 > INIT, "no task has init's number");
    }

    #[test]
    fn turns_go_round() {
        let mut t = Table::new();
        t.switched(0, Some(JSH), None);
        let (a, _) = ready(&mut t, JSH, "a", true);
        let (b, _) = ready(&mut t, JSH, "b", true);
        assert_eq!(t.next_ready(JSH, 0, None), Some(a));
        assert_eq!(t.next_ready(a, 0, None), Some(b));
        assert_eq!(t.next_ready(b, 0, None), Some(JSH));
        t.block(JSH, Wake { key: true, ..Wake::default() });
        assert_eq!(t.next_ready(b, 0, None), Some(a));
        t.block(a, Wake { until: Some(50), ..Wake::default() });
        assert_eq!(t.next_ready(b, 0, None), Some(b), "the only ready task runs again");
        t.block(b, Wake { until: Some(90), ..Wake::default() });
        assert_eq!(t.next_ready(b, 0, None), None);
        t.tick(60);
        assert_eq!(t.next_ready(b, 0, None), Some(a));
        t.wake_key();
        assert_eq!(t.next_ready(a, 0, None), Some(JSH));
    }

    #[test]
    fn who_was_woken_goes_first() {
        let mut t = Table::new();
        for n in ["a", "b", "c", "d", "e"] {
            ready(&mut t, JSH, n, true);
        }
        t.block(JSH, Wake { key: true, ..Wake::default() });
        // 1, 2 and 3 never rest; 4 and 5 wake each other, and only wait.
        t.block(4, Wake::default());
        t.block(5, Wake::default());
        assert_eq!(t.next_task(0, Some(3)), Some(1));
        t.wake(4);
        t.slice_over(0);
        assert_eq!(t.next_task(0, Some(1)), Some(4));
        t.wake(5);
        t.block(4, Wake::default());
        assert_eq!(t.next_task(0, Some(4)), Some(5));
        t.block(5, Wake::default());
        assert_eq!(t.next_task(0, Some(5)), Some(2), "the turns go on where they were");
        // Now 4 and 5 are at it all the time: they have their part of the
        // slices, and the others share the rest.
        t.wake(4);
        let (mut cur, mut turns) = (2, [0u32; 6]);
        for k in 0..600 {
            t.slice_over(0);
            cur = t.next_task(0, Some(cur)).unwrap();
            turns[cur] += 1;
            for _ in 0..k % 3 {
                if cur > 3 {
                    t.wake(9 - cur);
                    t.block(cur, Wake::default());
                    cur = t.next_task(0, Some(cur)).unwrap();
                }
            }
        }
        assert!(turns[1] >= 100 && turns[1].abs_diff(turns[2]) <= 1 && turns[2].abs_diff(turns[3]) <= 1, "{turns:?}");
        assert!((150..=300).contains(&(turns[4] + turns[5])), "{turns:?}");
        // One that ended after it was woken does not run.
        t.wake(4);
        t.wake(5);
        t.end(4, Outcome::Stopped);
        t.end(5, Outcome::Stopped);
        assert!((0..6).all(|_| t.next_task(0, Some(1)).unwrap() < 4));
    }

    #[test]
    fn jsh_goes_first_and_programs_share_the_rest() {
        let mut t = Table::new();
        t.switched(0, Some(JSH), None);
        for n in ["a", "b", "c"] {
            ready(&mut t, JSH, n, true);
        }
        // jsh is woken all the time: every other turn is its own, and the
        // programs still get as many turns as one another.
        let (mut cur, mut turns) = (JSH, [0; 4]);
        for _ in 0..600 {
            cur = t.next_task(0, Some(cur)).unwrap();
            turns[cur] += 1;
        }
        assert_eq!(turns, [300, 100, 100, 100]);
        // Asleep, it takes none; woken, it is next whoever runs.
        t.block(JSH, Wake { key: true, ..Wake::default() });
        assert_eq!(t.next_task(0, Some(3)), Some(1));
        assert_eq!(t.next_task(0, Some(1)), Some(2));
        t.wake_key();
        assert_eq!(t.next_task(0, Some(2)), Some(JSH));
    }

    /// What a CPU does at the end of a slice, or when its task blocked.
    fn turn(t: &mut Table, cpu: usize, cur: &mut Option<usize>) {
        t.slice_over(cpu);
        let next = t.next_task(cpu, *cur);
        if next != *cur {
            t.switched(cpu, *cur, next);
        }
        *cur = next;
    }

    #[test]
    fn several_cpus_share_the_tasks() {
        let mut t = Table::new();
        t.cpus = 0b1111;
        t.block(JSH, Wake { key: true, ..Wake::default() });
        t.switched(0, Some(JSH), None);
        for n in ["a", "b", "c", "d", "e", "f"] {
            ready(&mut t, JSH, n, true);
        }
        assert_eq!(t.to_wake(0b1111), 0b1111, "six tasks: all CPUs");
        assert_eq!(t.to_wake(0b1111), 0, "told once");
        let (mut cur, mut turns) = ([None; 4], [0u32; 7]);
        for k in 0..6000 {
            turn(&mut t, k % 4, &mut cur[k % 4]);
            let mut on: Vec<_> = cur.iter().flatten().collect();
            on.iter().for_each(|&&s| turns[s] += 1);
            on.sort();
            on.dedup();
            assert_eq!(on.len(), cur.iter().flatten().count(), "one task on two CPUs: {cur:?}");
        }
        assert!(turns[1..].iter().all(|n| n.abs_diff(turns[1]) < turns[1] / 20), "{turns:?}");
        // jsh is woken: on the first CPU only.
        t.wake_key();
        turn(&mut t, 1, &mut cur[1]);
        assert_ne!(cur[1], Some(JSH));
        turn(&mut t, 0, &mut cur[0]);
        assert_eq!(cur[0], Some(JSH));
    }

    #[test]
    fn a_slot_is_free_once_its_cpu_left_it() {
        let mut t = Table::new();
        t.cpus = 0b11;
        let (a, _) = ready(&mut t, JSH, "a", true);
        t.switched(1, None, Some(a));
        t.end(a, Outcome::Stopped);
        assert_eq!(t.cpu_of(a), Some(1));
        assert_ne!(t.spawn(JSH, "b", true).unwrap().0, a, "its stack is still used");
        t.switched(1, Some(a), None);
        assert_eq!(t.spawn(JSH, "c", true).unwrap().0, a);
    }

    #[test]
    fn a_task_stays_on_the_cpus_it_asked_for() {
        let mut t = Table::new();
        t.cpus = 0b111;
        let (a, _) = ready(&mut t, JSH, "a", true);
        assert!(!t.allow(a, 0b1000), "none of them is there");
        assert!(t.allow(a, 0b1100));
        assert_eq!(t.allowed(a), 0b100);
        assert_eq!((t.next_task(1, None), t.next_task(2, None)), (None, Some(a)));
        assert_eq!(t.to_wake(0b011), 0);
        assert_eq!(t.spawn(a, "child", false).map(|(s, _)| t.allowed(s)), Some(0b100));
        // That CPU is gone: it runs on any.
        t.cpus = 0b011;
        assert_eq!(t.next_task(1, None), Some(a));
        t.cpus = 0b001;
        assert_eq!(t.next_task(1, None), None, "a CPU that is let go of runs nothing");
    }

    #[test]
    fn a_new_task_waits_until_it_is_loaded() {
        let mut t = Table::new();
        t.switched(0, Some(JSH), None);
        let (s, _) = t.spawn(JSH, "x", false).unwrap();
        assert_eq!(t.next_ready(JSH, 0, None), Some(JSH));
        t.release(s);
        assert_eq!(t.used().count(), 1);
    }

    #[test]
    fn wait_before_the_end() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "parent", false);
        let (c, cid) = ready(&mut t, p, "child", false);
        assert_eq!(t.wait(p, cid), WaitNow::Blocked);
        assert_eq!(t.next_ready(JSH, 0, None), Some(c));
        assert_eq!(t.end(c, Outcome::Exited(7)), Ended::Collected);
        assert_eq!(t.get(p).state, State::Ready);
        assert_eq!(t.take_result(p), Some(Outcome::Exited(7)));
        assert_eq!(t.get(c).state, State::Free);
    }

    #[test]
    fn wait_after_the_end() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "parent", false);
        let (c, cid) = ready(&mut t, p, "child", false);
        assert_eq!(t.end(c, Outcome::Exited(3)), Ended::Kept);
        assert_eq!(t.wait(p, cid), WaitNow::Done(Outcome::Exited(3)));
        assert_eq!(t.get(c).state, State::Free);
        assert_eq!(t.wait(p, cid), WaitNow::NoSuchTask, "collected once only");
    }

    #[test]
    fn only_the_parent_waits() {
        let mut t = Table::new();
        let (a, _) = ready(&mut t, JSH, "a", false);
        let (b, _) = ready(&mut t, JSH, "b", false);
        let (c, cid) = ready(&mut t, a, "c", false);
        assert_eq!(t.wait(b, cid), WaitNow::NoSuchTask, "not b's child");
        assert_eq!(t.wait(JSH, cid), WaitNow::NoSuchTask, "not jsh's either");
        assert_eq!(t.end(c, Outcome::Exited(0)), Ended::Kept);
        assert_eq!(t.wait(b, cid), WaitNow::NoSuchTask, "b can't take its result");
        assert_eq!(t.wait(a, cid), WaitNow::Done(Outcome::Exited(0)));
        assert_eq!(t.get(b).state, State::Ready);
    }

    #[test]
    fn descendants_come_before_their_parents() {
        let mut t = Table::new();
        let (a, _) = ready(&mut t, JSH, "a", false);
        let (other, _) = ready(&mut t, JSH, "other", true);
        let (b, _) = ready(&mut t, a, "b", false);
        let (c, _) = ready(&mut t, b, "c", false);
        let (d, _) = ready(&mut t, a, "d", false);
        let (e, _) = ready(&mut t, d, "e", false);
        t.end(e, Outcome::Exited(0));
        let mut out = [0; MAX_TASKS];
        let n = t.descendants(a, &mut out);
        let list = &out[..n];
        assert_eq!(list.len(), 3, "b, c, d; not e (ended) nor other");
        assert!(!list.contains(&other) && !list.contains(&a) && !list.contains(&e));
        let at = |s| list.iter().position(|&x| x == s).unwrap();
        assert!(at(c) < at(b));
        assert!(at(d) < list.len());
        assert_eq!(t.descendants(c, &mut out), 0);
    }

    #[test]
    fn waiting_for_nothing() {
        let mut t = Table::new();
        let (a, aid) = ready(&mut t, JSH, "a", false);
        assert_eq!(t.wait(a, aid), WaitNow::NoSuchTask, "itself");
        assert_eq!(t.wait(a, 0), WaitNow::NoSuchTask, "jsh");
        assert_eq!(t.wait(a, 99), WaitNow::NoSuchTask);
        assert_eq!(t.get(a).state, State::Ready);
    }

    #[test]
    fn what_a_task_left_behind_is_still_below_it() {
        let mut t = Table::new();
        let (service, _) = ready(&mut t, JSH, "service", false);
        let (child, _) = ready(&mut t, service, "child", false);
        let (grandchild, _) = ready(&mut t, child, "grandchild", false);
        let (great, _) = ready(&mut t, grandchild, "great", false);
        let (other, _) = ready(&mut t, JSH, "other", false);
        t.end(child, Outcome::Exited(0));
        assert_eq!(t.get(grandchild).parent, JSH);
        let mut out = [0; MAX_TASKS];
        let n = t.descendants(service, &mut out);
        assert_eq!(&out[..n], &[great, grandchild]);
        assert!(!out[..n].contains(&other));
        let n = t.descendants(grandchild, &mut out);
        assert_eq!(&out[..n], &[great]);
    }

    #[test]
    fn children_outlive_their_parent() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "p", false);
        let (live, _) = ready(&mut t, p, "live", false);
        let (dead, _) = ready(&mut t, p, "dead", false);
        assert_eq!(t.end(dead, Outcome::Exited(0)), Ended::Kept);
        t.wait(JSH, t.get(p).id);
        assert_eq!(t.end(p, Outcome::Exited(0)), Ended::Collected);
        assert_eq!(t.get(dead).state, State::Free, "an ended child is freed with its parent");
        assert_eq!(t.get(live).parent, JSH);
        assert!(t.get(live).background);
        assert_eq!(t.end(live, Outcome::Exited(1)), Ended::Report, "jsh reports it");
        assert_eq!(t.used().count(), 1);
    }

    #[test]
    fn some_take_in_what_others_leave() {
        let mut t = Table::new();
        let (init, _) = ready(&mut t, JSH, "init", false);
        let (p, _) = ready(&mut t, init, "p", false);
        let (live, _) = ready(&mut t, p, "live", false);
        let (dead, _) = ready(&mut t, p, "dead", false);
        t.end(dead, Outcome::Exited(3));
        assert_eq!(t.end_to(p, Outcome::Exited(0), init), Ended::Kept);
        assert_eq!((t.get(live).parent, t.get(live).background), (init, false));
        assert_eq!((t.get(dead).parent, t.get(dead).state), (init, State::Ended(Outcome::Exited(3))));
        assert_eq!(t.end(live, Outcome::Exited(0)), Ended::Kept);
    }

    #[test]
    fn background_tasks_are_reported() {
        let mut t = Table::new();
        let (s, id) = ready(&mut t, JSH, "clock", true);
        assert_eq!(t.find_live(id), Some(s));
        assert_eq!(t.end(s, Outcome::Exited(0)), Ended::Report);
        assert_eq!(t.find(id), None);
    }

    #[test]
    fn the_table_fills_up_and_ids_are_not_reused() {
        let mut t = Table::new();
        let mut last = 0;
        for _ in 1..MAX_TASKS {
            last = ready(&mut t, JSH, "x", true).1;
        }
        assert!(t.spawn(JSH, "one more", true).is_none());
        let s = t.find(last).unwrap();
        t.end(s, Outcome::Stopped);
        let (s2, id2) = t.spawn(JSH, "again", true).unwrap();
        assert_eq!(s2, s);
        assert!(id2 > last);
        assert_eq!(t.find(last), None);
    }

    #[test]
    fn jsh_and_ended_tasks_cannot_be_stopped() {
        let mut t = Table::new();
        assert_eq!(t.find_live(0), None);
        let (s, id) = ready(&mut t, JSH, "x", false);
        t.end(s, Outcome::Exited(0));
        assert_eq!(t.find_live(id), None);
        assert_eq!(t.find(id), Some(s));
    }

    #[test]
    fn threads_end_quietly() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "p", false);
        let (th, _) = t.spawn_thread(p, "p").unwrap();
        t.set_ready(th);
        assert_eq!(t.get(th).group, t.get(p).group);
        assert_eq!(t.wait_child(p, false, &mut |_, _| true), WaitChild::NoChild, "a thread is no child");
        let mut out = [0; MAX_TASKS];
        assert_eq!(t.descendants(p, &mut out), 1, "but stopping p stops it");
        assert_eq!(t.end(th, Outcome::Exited(0)), Ended::Collected);
        assert_eq!(t.get(th).state, State::Free);
    }

    #[test]
    fn waiting_for_any_child() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "p", false);
        let (th, _) = t.spawn_thread(p, "p").unwrap();
        t.set_ready(th);
        let (a, aid) = ready(&mut t, p, "a", false);
        let (b, bid) = ready(&mut t, p, "b", false);
        assert_eq!(t.wait_child(p, false, &mut |_, _| true), WaitChild::Running);
        t.block(th, Wake { child: Some(p), ..Wake::default() });
        assert_eq!(t.end(b, Outcome::Exited(4)), Ended::Kept);
        assert_eq!(t.get(th).state, State::Ready, "a child's end wakes the waiting thread");
        assert_eq!(t.wait_child(p, false, &mut |_, id| id == aid), WaitChild::Running, "a is still running");
        for keep in [true, false] {
            assert_eq!(t.wait_child(p, keep, &mut |_, _| true), WaitChild::Done(b, bid, Outcome::Exited(4)));
        }
        assert_eq!(t.get(b).state, State::Free);
        t.end(a, Outcome::Stopped);
        assert_eq!(t.wait_child(p, false, &mut |s, id| (s, id) == (a, aid)), WaitChild::Done(a, aid, Outcome::Stopped));
        assert_eq!(t.wait_child(p, false, &mut |_, _| true), WaitChild::NoChild);
        assert_eq!(t.get(p).state, State::Ready);
    }

    #[test]
    fn renaming() {
        let mut t = Table::new();
        let (p, _) = ready(&mut t, JSH, "p", false);
        t.set_name(p, "sh");
        assert_eq!(t.get(p).name(), "sh");
    }

    #[test]
    fn no_more_than_the_memory_allows() {
        let mut t = Table::new();
        t.most = 3;
        assert_eq!([0; 3].map(|_| t.spawn(JSH, "p", true).map(|s| s.0)), [Some(1), Some(2), None]);
    }

    #[test]
    fn long_names_are_cut() {
        let mut t = Table::new();
        let (s, _) = t.spawn(JSH, "a_very_long_program_name_that_goes_on_and_on", true).unwrap();
        assert_eq!(t.get(s).name().len(), NAME_MAX);
    }
}
