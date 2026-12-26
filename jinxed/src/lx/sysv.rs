//! System V shared memory, semaphores and message queues (`shmget`,
//! `semget`, `msgget` and theirs): things with a number and a key that stay
//! until they are removed. PostgreSQL, fakeroot and old X programs use them.
//! Programs kept apart have their own.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::ipc::{operate, room, Letters, Op, Sem, Tried, Want, HEAD, LETTER_MAX, MAX, OPS_MAX, QUEUE_BYTES, SEM_MAX, SET_MAX, SHM_BYTES};
use jinxed::linux::view::View;
use jinxed::linux::vma::Kind;
use jinxed::linux::{page_up, PAGE};
use jinxed::tasks::{Slots, MAX_TASKS};

use super::mem::{self, user};
use super::{memfd, misc, Lx};
use crate::{process, sched};

/// Things of each sort a program kept apart may have.
const OF_VIEW: usize = 8;
/// A queue's buffer: letters, and what each takes besides (`HEAD`).
const QUEUE_PAGES: u64 = 8;
/// Things to undo when programs end, of all programs.
const UNDOS: usize = 256;

const IPC_CREAT: u64 = 0o1000;
const IPC_EXCL: u64 = 0o2000;
const IPC_NOWAIT: u64 = 0o4000;
const IPC_RMID: u64 = 0;
const IPC_SET: u64 = 1;
const IPC_STAT: u64 = 2;
const IPC_INFO: u64 = 3;
const SEM_UNDO: i16 = 0x1000;

/// What the three sorts have in common.
#[derive(Clone, Copy)]
struct Head {
    /// 0: free. Else the number it goes by is `turn * MAX + its place`.
    used: bool,
    turn: u32,
    key: u32,
    mode: u32,
    /// Whose it is (`shm::scope`).
    scope: usize,
    /// Times: changed, and the two of its sort.
    ctime: u64,
    times: [u64; 2],
    /// Who made it, and who used it last (in the two ways of its sort).
    maker: u32,
    last: [u32; 2],
    waiters: Slots,
}

const FREE: Head = Head { used: false, turn: 0, key: 0, mode: 0, scope: 0, ctime: 0, times: [0; 2], maker: 0, last: [0; 2], waiters: Slots::EMPTY };

#[derive(Clone, Copy)]
struct Segment {
    head: Head,
    mem: u8,
    gen: u16,
    size: u64,
}

#[derive(Clone, Copy)]
struct Set {
    head: Head,
    /// The page its semaphores are in, and how many.
    at: u64,
    n: usize,
}

#[derive(Clone, Copy)]
struct Queue {
    head: Head,
    at: u64,
    letters: Letters,
    most: u64,
}

/// `value` to add to semaphore `num` of `set` when process `pid` ends.
#[derive(Clone, Copy)]
struct Undo {
    pid: u32,
    set: usize,
    num: u16,
    value: i32,
}

static mut SEGMENTS: [Segment; MAX] = [Segment { head: FREE, mem: 0, gen: 0, size: 0 }; MAX];
static mut SETS: [Set; MAX] = [Set { head: FREE, at: 0, n: 0 }; MAX];
static mut QUEUES: [Queue; MAX] = [Queue { head: FREE, at: 0, letters: Letters::EMPTY, most: 0 }; MAX];
static mut UNDO: [Undo; UNDOS] = [Undo { pid: 0, set: 0, num: 0, value: 0 }; UNDOS];
/// What the task in each slot waits for (`semncnt`): the set (its place, 1
/// more; 0: none), the semaphore, and whether for zero.
static mut WAITS: [(u8, u16, bool); MAX_TASKS] = [(0, 0, false); MAX_TASKS];

fn segments() -> &'static mut [Segment; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(SEGMENTS) }
}
fn sets() -> &'static mut [Set; MAX] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(SETS) }
}
fn queues() -> &'static mut [Queue; MAX] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(QUEUES) }
}
fn undos() -> &'static mut [Undo; UNDOS] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(UNDO) }
}
fn waits() -> &'static mut [(u8, u16, bool); MAX_TASKS] {
    // SAFETY: as above.
    unsafe { &mut *addr_of_mut!(WAITS) }
}

trait Thing: Copy {
    fn head(&mut self) -> &mut Head;
}
impl Thing for Segment {
    fn head(&mut self) -> &mut Head {
        &mut self.head
    }
}
impl Thing for Set {
    fn head(&mut self) -> &mut Head {
        &mut self.head
    }
}
impl Thing for Queue {
    fn head(&mut self) -> &mut Head {
        &mut self.head
    }
}

fn now() -> u64 {
    misc::real_ns() / 1_000_000_000
}

fn number(i: usize, h: &Head) -> i64 {
    (h.turn as usize * MAX + i) as i64
}

impl Head {
    /// May it be used so (bits 4: read, 2: write)? All are one user's.
    fn may(&self, how: u32) -> Result<(), i64> {
        if how & !(self.mode >> 6) & 7 != 0 { Err(-EACCES) } else { Ok(()) }
    }

    fn wake(&self) {
        for slot in self.waiters.iter() {
            sched::wake_slot(slot);
        }
    }

    /// `struct ipc64_perm`.
    fn perm(&self, b: &mut [u8]) {
        for (at, v) in [(0, self.key), (4, UID), (8, UID), (12, UID), (16, UID), (20, self.mode), (24, self.turn & 0xffff)] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

fn fresh(h: &Head, key: u32, flags: u64, lx: &Lx) -> Head {
    // Numbers stay positive, and one removed is not soon another's.
    let turn = (h.turn + 1) % (i32::MAX as u32 / MAX as u32);
    Head { used: true, turn, key, mode: flags as u32 & 0o777, scope: super::shm::scope(lx.view), ctime: now(), maker: lx.leader, ..FREE }
}

/// The place of the one with number `id`.
fn find<T: Thing>(all: &mut [T; MAX], lx: &Lx, id: u64) -> Result<usize, i64> {
    let id = usize::try_from(id as i32).map_err(|_| -EINVAL)?;
    let h = all[id % MAX].head();
    if h.used && h.turn as usize == id / MAX && h.scope == super::shm::scope(lx.view) { Ok(id % MAX) } else { Err(-EINVAL) }
}

/// The one with `key` (Ok), or a free place for a new one (Err).
fn get<T: Thing>(all: &mut [T; MAX], lx: &Lx, key: u32, flags: u64) -> Result<Result<usize, usize>, i64> {
    let scope = super::shm::scope(lx.view);
    if key != 0 {
        if let Some(i) = all.iter_mut().position(|t| t.head().used && t.head().key == key && t.head().scope == scope) {
            if flags & (IPC_CREAT | IPC_EXCL) == IPC_CREAT | IPC_EXCL {
                return Err(-EEXIST);
            }
            let how = (flags >> 6 | flags >> 3 | flags) as u32 & 7;
            all[i].head().may(how)?;
            return Ok(Ok(i));
        }
        if flags & IPC_CREAT == 0 {
            return Err(-ENOENT);
        }
    }
    if scope != 0 && all.iter_mut().map(|t| t.head()).filter(|h| h.used && h.scope == scope).count() >= OF_VIEW {
        return Err(-ENOSPC);
    }
    all.iter_mut().position(|t| !t.head().used).map(Err).ok_or(-ENOSPC)
}

/// The number for a `*ctl` that names a place in the table (`*_STAT`).
fn at_place<T: Thing>(all: &mut [T; MAX], lx: &Lx, i: u64) -> Result<usize, i64> {
    let i = i as u32 as usize;
    let fine = i < MAX && all[i].head().used && all[i].head().scope == super::shm::scope(lx.view);
    fine.then_some(i).ok_or(-EINVAL)
}

/// Places in use, up to the last one (what `*_INFO` answers).
fn last<T: Thing>(all: &mut [T; MAX]) -> i64 {
    all.iter_mut().rposition(|t| t.head().used).unwrap_or(0) as i64
}

/// The calling thread waits for a change of the thing whose waiters `on`
/// gives, until `until`.
fn wait(on: fn(usize) -> &'static mut Head, i: usize, until: Option<u64>) -> Result<(), i64> {
    let (me, turn) = (sched::current_slot(), on(i).turn);
    on(i).waiters.add(me);
    let r = super::signal::block(until);
    on(i).waiters.remove(me);
    if !on(i).used || on(i).turn != turn {
        return Err(-EIDRM);
    }
    r
}

fn put(lx: &mut Lx, root: u64, at: u64, b: &[u8]) -> Result<i64, i64> {
    user(lx, root, at, b.len() as u64, true).ok_or(-EFAULT)?.copy_from_slice(b);
    Ok(0)
}

fn put64(b: &mut [u8], list: &[(usize, u64)]) {
    for (at, v) in list {
        b[*at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// IPC_SET: who owns it (only who does already) and its rights, at `at`.
fn set_perm(lx: &mut Lx, root: u64, at: u64, len: u64, h: &mut Head) -> Result<&'static mut [u8], i64> {
    let b = user(lx, root, at, len, false).ok_or(-EFAULT)?;
    let w = |k: usize| u32::from_le_bytes(b[k..k + 4].try_into().unwrap());
    if w(4) != UID || w(8) != UID {
        return Err(-EPERM);
    }
    h.mode = h.mode & !0o777 | w(20) & 0o777;
    h.ctime = now();
    Ok(b)
}

// Shared memory.

/// How many places in programs' memory show segment `s`. (An area starts
/// where the segment does: pieces cut off one do not count.)
fn attached(s: &Segment) -> u64 {
    let of = |l: &'static Lx| l.vmas.all().iter().filter(|v| matches!(v.kind, Kind::Shared { mem, gen, base, .. } if (mem, gen) == (s.mem, s.gen) && base == v.start)).count() as u64;
    super::all().map(of).sum()
}

/// Forgets the removed ones nobody shows any more (their memory went with
/// the last one: `io::collect`).
fn tidy() {
    for s in segments().iter_mut().filter(|s| s.head.used && s.head.mode & DEST != 0) {
        if attached(s) == 0 {
            s.head.used = false;
        }
    }
}

/// In `mode`: it is removed, and goes with the last who shows it.
const DEST: u32 = 0o1000;

pub fn shmget(lx: &Lx, a: [u64; 6]) -> Result<i64, i64> {
    tidy();
    let (key, size, flags) = (a[0] as u32, a[1], a[2]);
    let i = match get(segments(), lx, key, flags)? {
        Ok(i) if size > segments()[i].size => return Err(-EINVAL),
        Ok(i) => return Ok(number(i, &segments()[i].head)),
        Err(i) => i,
    };
    // SHM_HUGETLB: there are none.
    if size == 0 || size > SHM_BYTES || flags & 0o4000 != 0 {
        return Err(-EINVAL);
    }
    let (mem, gen) = memfd::new_unnamed(page_up(size).ok_or(-EINVAL)?)?;
    memfd::keep(mem, gen);
    let s = &mut segments()[i];
    *s = Segment { head: fresh(&s.head, key, flags, lx), mem, gen, size };
    Ok(number(i, &s.head))
}

pub fn shmat(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    const RDONLY: u64 = 0o10000;
    const RND: u64 = 0o20000;
    const REMAP: u64 = 0o40000;
    const EXEC: u64 = 0o100000;
    tidy();
    let i = find(segments(), lx, a[0])?;
    let s = segments()[i];
    let ro = a[2] & RDONLY != 0;
    s.head.may(if ro { 4 } else { 6 })?;
    let at = if a[2] & RND != 0 { a[1] & !(PAGE - 1) } else { a[1] };
    if at % PAGE != 0 || a[2] & REMAP != 0 && at == 0 {
        return Err(-EINVAL);
    }
    let prot = 1 | if ro { 0 } else { 2 } | if a[2] & EXEC != 0 { 4 } else { 0 };
    // Where it wants it, or nowhere: MAP_SHARED, MAP_FIXED(_NOREPLACE).
    let place = match at {
        0 => 0,
        _ if a[2] & REMAP != 0 => 0x10,
        _ => 0x10_0000,
    };
    // As `mmap` of a file that is there only for that.
    let fd = lx.fds.open(Fd::Mem { id: s.mem, gen: s.gen, pos: 0, ro }, true).ok_or(-ENOMEM)?;
    let r = mem::mmap(lx, root, [at, page_up(s.size).unwrap_or(0), prot, 1 | place, fd as u64, 0]);
    lx.fds.close(fd);
    let at = r.map_err(|e| if e == -EEXIST { -EINVAL } else { e })?;
    let h = &mut segments()[i].head;
    (h.times[0], h.last[0]) = (now(), lx.leader);
    Ok(at)
}

pub fn shmdt(lx: &mut Lx, root: u64, at: u64) -> Result<i64, i64> {
    let v = lx.vmas.find(at).filter(|v| v.start == at).ok_or(-EINVAL)?;
    let Kind::Shared { mem, gen, base, .. } = v.kind else { return Err(-EINVAL) };
    let i = segments().iter().position(|s| s.head.used && (s.mem, s.gen) == (mem, gen) && base == at).ok_or(-EINVAL)?;
    let s = &mut segments()[i];
    (s.head.times[1], s.head.last[0]) = (now(), lx.leader);
    // (What was unmapped of it since stays so; nothing else can be there but
    // what the program put there itself: that stays, too.)
    let end = at + page_up(s.size).unwrap_or(0);
    let mut from = at;
    while let Some(v) = lx.vmas.all().iter().find(|v| v.start >= from && v.end <= end && v.kind == (Kind::Shared { mem, gen, base, ro: matches!(v.kind, Kind::Shared { ro: true, .. }) })).copied() {
        mem::munmap(lx, root, v.start, v.end - v.start)?;
        from = v.end;
    }
    tidy();
    Ok(0)
}

pub fn shmctl(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    tidy();
    let cmd = a[1] & !0x100;
    let mut b = [0u8; 112];
    match cmd {
        IPC_INFO => {
            put64(&mut b, &[(0, SHM_BYTES), (8, 1), (16, MAX as u64), (24, MAX as u64), (32, SHM_PAGES)]);
            put(lx, root, a[2], &b[..72])?;
            Ok(last(segments()))
        }
        // SHM_INFO
        14 => {
            let used = segments().iter().filter(|s| s.head.used);
            let (n, all) = used.fold((0, 0), |(n, all), s| (n + 1, all + page_up(s.size).unwrap_or(0) / PAGE));
            put64(&mut b, &[(0, n), (8, all), (16, all)]);
            put(lx, root, a[2], &b[..48])?;
            Ok(last(segments()))
        }
        // SHM_STAT, SHM_STAT_ANY
        IPC_STAT | 13 | 15 => {
            let i = if cmd == IPC_STAT { find(segments(), lx, a[0])? } else { at_place(segments(), lx, a[0])? };
            let s = segments()[i];
            if cmd != 15 {
                s.head.may(4)?;
            }
            s.head.perm(&mut b);
            put64(&mut b, &[(48, s.size), (56, s.head.times[0]), (64, s.head.times[1]), (72, s.head.ctime), (80, s.head.maker as u64 | (s.head.last[0] as u64) << 32), (88, attached(&s))]);
            put(lx, root, a[2], &b)?;
            Ok(if cmd == IPC_STAT { 0 } else { number(i, &s.head) })
        }
        IPC_SET => {
            let i = find(segments(), lx, a[0])?;
            set_perm(lx, root, a[2], 112, &mut segments()[i].head).map(|_| 0)
        }
        IPC_RMID => {
            let s = &mut segments()[find(segments(), lx, a[0])?];
            if s.head.mode & DEST == 0 {
                s.head.mode |= DEST;
                s.head.key = 0;
                memfd::drop(s.mem, s.gen);
            }
            if attached(s) == 0 {
                s.head.used = false;
                super::io::collect();
            }
            Ok(0)
        }
        // SHM_LOCK, SHM_UNLOCK: nothing is swapped out.
        11 | 12 => find(segments(), lx, a[0]).map(|_| 0),
        _ => Err(-EINVAL),
    }
}

/// Most pages all segments may have (SHMALL).
const SHM_PAGES: u64 = SHM_BYTES / PAGE * MAX as u64;

// Semaphores.

fn sems(s: &Set) -> &'static mut [Sem] {
    // SAFETY: the page `semget` took for this set, `n` of them (`SET_MAX`).
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(s.at) as *mut Sem, s.n) }
}

fn set_head(i: usize) -> &'static mut Head {
    &mut sets()[i].head
}

pub fn semget(lx: &Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (key, n, flags) = (a[0] as u32, a[1] as u32 as usize, a[2]);
    if n > SET_MAX {
        return Err(-EINVAL);
    }
    let i = match get(sets(), lx, key, flags)? {
        Ok(i) if n > sets()[i].n => return Err(-EINVAL),
        Ok(i) => return Ok(number(i, set_head(i))),
        Err(i) => i,
    };
    if n == 0 {
        return Err(-EINVAL);
    }
    let at = process::frames().alloc_big(1).ok_or(-ENOMEM)?;
    let s = &mut sets()[i];
    *s = Set { head: fresh(&s.head, key, flags, lx), at, n };
    sems(s).fill(Sem::default());
    Ok(number(i, &s.head))
}

fn remove_set(i: usize) {
    let s = &mut sets()[i];
    s.head.used = false;
    process::frames().free_contiguous(s.at, 1);
    for u in undos().iter_mut().filter(|u| u.set == i) {
        u.pid = 0;
    }
    s.head.wake();
}

pub fn semctl(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (cmd, arg) = (a[2] & !0x100, a[3]);
    let mut b = [0u8; 104];
    match cmd {
        // IPC_INFO, SEM_INFO
        IPC_INFO | 19 => {
            let (mut n, mut all) = (0, 0);
            for s in sets().iter().filter(|s| s.head.used) {
                (n, all) = (n + 1, all + s.n as u32);
            }
            let (used, total) = if cmd == 19 { (n, all) } else { (20, SEM_MAX as u32) };
            let sems = (MAX * SET_MAX) as u32;
            let info = [sems, MAX as u32, sems, UNDOS as u32, SET_MAX as u32, OPS_MAX as u32, UNDOS as u32, used, SEM_MAX as u32, total];
            for (b, v) in b.chunks_exact_mut(4).zip(info) {
                b.copy_from_slice(&v.to_le_bytes());
            }
            put(lx, root, arg, &b[..40])?;
            return Ok(last(sets()));
        }
        // SEM_STAT, SEM_STAT_ANY
        IPC_STAT | 18 | 20 => {
            let i = if cmd == IPC_STAT { find(sets(), lx, a[0])? } else { at_place(sets(), lx, a[0])? };
            let s = sets()[i];
            if cmd != 20 {
                s.head.may(4)?;
            }
            s.head.perm(&mut b);
            put64(&mut b, &[(48, s.head.times[0]), (64, s.head.ctime), (80, s.n as u64)]);
            put(lx, root, arg, &b)?;
            return Ok(if cmd == IPC_STAT { 0 } else { number(i, &s.head) });
        }
        _ => {}
    }
    let i = find(sets(), lx, a[0])?;
    let s = sets()[i];
    let one = || Ok(a[1] as u32 as usize).and_then(|n| if n < s.n { Ok(n) } else { Err(-EINVAL) });
    let waiting = |zero: bool| one().map(|n| waits().iter().filter(|w| (w.0 as usize, w.1 as usize, w.2) == (i + 1, n, zero)).count() as i64);
    let changed = |only: Option<usize>| {
        // What programs did to it before counts no more.
        for u in undos().iter_mut().filter(|u| u.set == i && only.is_none_or(|n| u.num as usize == n)) {
            u.pid = 0;
        }
        set_head(i).ctime = now();
        set_head(i).wake();
        Ok(0)
    };
    match cmd {
        IPC_SET => set_perm(lx, root, arg, 104, set_head(i)).map(|_| 0),
        IPC_RMID => {
            remove_set(i);
            Ok(0)
        }
        // GETPID, GETVAL, GETALL, GETNCNT, GETZCNT, SETVAL, SETALL
        11..=15 => {
            s.head.may(4)?;
            match cmd {
                11 => Ok(sems(&s)[one()?].pid as i64),
                12 => Ok(sems(&s)[one()?].value as i64),
                13 => {
                    let to = user(lx, root, arg, s.n as u64 * 2, true).ok_or(-EFAULT)?;
                    for (b, v) in to.chunks_exact_mut(2).zip(sems(&s)) {
                        b.copy_from_slice(&(v.value as u16).to_le_bytes());
                    }
                    Ok(0)
                }
                _ => waiting(cmd == 15),
            }
        }
        16 => {
            let n = one()?;
            s.head.may(2)?;
            let v = u32::try_from(arg as i32).ok().filter(|v| *v <= SEM_MAX as u32).ok_or(-ERANGE)?;
            sems(&s)[n] = Sem { value: v, pid: lx.leader };
            changed(Some(n))
        }
        17 => {
            s.head.may(2)?;
            let mut from = [0; SET_MAX * 2];
            let from = &mut from[..s.n * 2];
            if !mem::read_into(lx, root, arg, from) {
                return Err(-EFAULT);
            }
            let values = || from.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
            if values().any(|v| v > SEM_MAX as u32) {
                return Err(-ERANGE);
            }
            for (s, value) in sems(&s).iter_mut().zip(values()) {
                *s = Sem { value, pid: lx.leader };
            }
            changed(None)
        }
        _ => Err(-EINVAL),
    }
}

/// `semop`, and `semtimedop` with the time at `time` (0: none).
pub fn semop(lx: &mut Lx, root: u64, a: [u64; 6], time: u64) -> Result<i64, i64> {
    let n = a[2] as usize;
    if n == 0 || a[2] > OPS_MAX as u64 {
        return Err(if n == 0 { -EINVAL } else { -E2BIG });
    }
    let b = user(lx, root, a[1], a[2] * 6, false).ok_or(-EFAULT)?;
    let mut ops = [Op::default(); OPS_MAX];
    for (o, b) in ops.iter_mut().zip(b.chunks_exact(6)) {
        let w = |k: usize| i16::from_le_bytes([b[k], b[k + 1]]);
        *o = Op { num: w(0) as u16, op: w(2), flags: w(4) };
    }
    let ops = &ops[..n];
    let until = match time {
        0 => None,
        at => {
            let b: [u8; 16] = user(lx, root, at, 16, false).ok_or(-EFAULT)?.try_into().unwrap();
            let ns = read_timespec(&b).ok_or(-EINVAL)?;
            Some(sched::now_ms().saturating_add(ns.div_ceil(1_000_000)))
        }
    };
    let i = find(sets(), lx, a[0])?;
    let s = sets()[i];
    if ops.iter().any(|o| o.num as usize >= s.n) {
        return Err(-EFBIG);
    }
    s.head.may(if ops.iter().any(|o| o.op != 0) { 2 } else { 4 })?;
    let id = lx.leader;
    loop {
        // Room to remember what is to be undone, before anything is done.
        let undone = |o: &Op| undos().iter().position(|u| (u.pid, u.set, u.num) == (id, i, o.num));
        let undo = || ops.iter().filter(|o| o.flags & SEM_UNDO != 0 && o.op != 0);
        let new = undo().filter(|o| undone(o).is_none()).count();
        if new > undos().iter().filter(|u| u.pid == 0).count() {
            return Err(-ENOSPC);
        }
        let all = |num: u16| undo().filter(|o| o.num == num).map(|o| -(o.op as i32)).sum::<i32>();
        if undo().any(|o| (undone(o).map_or(0, |u| undos()[u].value) + all(o.num)).abs() > SEM_MAX) {
            return Err(-ERANGE);
        }
        let stuck = match operate(sems(&s), ops, id)? {
            Tried::Done => {
                for o in undo() {
                    let u = undone(o).or_else(|| undos().iter().position(|u| u.pid == 0));
                    if let Some(u) = u.map(|u| &mut undos()[u]) {
                        let before = if u.pid == 0 { 0 } else { u.value };
                        *u = Undo { pid: id, set: i, num: o.num, value: before - o.op as i32 };
                    }
                }
                let h = set_head(i);
                h.times[0] = now();
                h.wake();
                return Ok(0);
            }
            Tried::Wait(o) => o,
        };
        if stuck.flags as u64 & IPC_NOWAIT != 0 || until.is_some_and(|u| u <= sched::now_ms()) {
            return Err(-EAGAIN);
        }
        let me = sched::current_slot();
        waits()[me] = (i as u8 + 1, stuck.num, stuck.op == 0);
        let r = wait(set_head, i, until);
        waits()[me] = (0, 0, false);
        r?;
    }
}

// Message queues.

fn queue_head(i: usize) -> &'static mut Head {
    &mut queues()[i].head
}

fn buffer(q: &Queue) -> &'static mut [u8] {
    // SAFETY: the frames `msgget` took for this queue.
    unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(q.at), (QUEUE_PAGES * PAGE) as usize) }
}

pub fn msgget(lx: &Lx, a: [u64; 6]) -> Result<i64, i64> {
    let (key, flags) = (a[0] as u32, a[1]);
    let i = match get(queues(), lx, key, flags)? {
        Ok(i) => return Ok(number(i, queue_head(i))),
        Err(i) => i,
    };
    let at = process::frames().alloc_big(QUEUE_PAGES).ok_or(-ENOMEM)?;
    let q = &mut queues()[i];
    *q = Queue { head: fresh(&q.head, key, flags, lx), at, letters: Letters::EMPTY, most: QUEUE_BYTES };
    Ok(number(i, &q.head))
}

fn remove_queue(i: usize) {
    let q = &mut queues()[i];
    q.head.used = false;
    process::frames().free_contiguous(q.at, QUEUE_PAGES);
    q.head.wake();
}

pub fn msgctl(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let cmd = a[1] & !0x100;
    let mut b = [0u8; 120];
    match cmd {
        // IPC_INFO, MSG_INFO: pool, map, max, mnb, mni, ssz, tql, seg.
        IPC_INFO | 12 => {
            let used = || queues().iter().filter(|q| q.head.used);
            let (n, letters, bytes) = used().fold((0, 0, 0), |(n, l, b), q| (n + 1, l + q.letters.count as u32, b + q.letters.bytes as u32));
            let most = (QUEUE_BYTES as usize * MAX) as u32;
            let (pool, map, tql) = if cmd == 12 { (n, letters, bytes) } else { (most / 1024, QUEUE_BYTES as u32, QUEUE_BYTES as u32) };
            let info = [pool, map, LETTER_MAX as u32, QUEUE_BYTES as u32, MAX as u32, HEAD as u32, tql, 0xffff];
            for (b, v) in b.chunks_exact_mut(4).zip(info) {
                b.copy_from_slice(&v.to_le_bytes());
            }
            put(lx, root, a[2], &b[..32])?;
            Ok(last(queues()))
        }
        // MSG_STAT, MSG_STAT_ANY
        IPC_STAT | 11 | 13 => {
            let i = if cmd == IPC_STAT { find(queues(), lx, a[0])? } else { at_place(queues(), lx, a[0])? };
            let q = queues()[i];
            if cmd != 13 {
                q.head.may(4)?;
            }
            q.head.perm(&mut b);
            let (h, l) = (&q.head, &q.letters);
            put64(&mut b, &[(48, h.times[0]), (56, h.times[1]), (64, h.ctime), (72, l.bytes), (80, l.count), (88, q.most), (96, h.last[0] as u64 | (h.last[1] as u64) << 32)]);
            put(lx, root, a[2], &b)?;
            Ok(if cmd == IPC_STAT { 0 } else { number(i, &q.head) })
        }
        IPC_SET => {
            let q = &mut queues()[find(queues(), lx, a[0])?];
            let b = user(lx, root, a[2], 120, false).ok_or(-EFAULT)?;
            let most = u64::from_le_bytes(b[88..96].try_into().unwrap());
            // More than the system's is for root.
            if most > QUEUE_BYTES {
                return Err(-EPERM);
            }
            set_perm(lx, root, a[2], 120, &mut q.head)?;
            q.most = most;
            q.head.wake();
            Ok(0)
        }
        IPC_RMID => {
            remove_queue(find(queues(), lx, a[0])?);
            Ok(0)
        }
        _ => Err(-EINVAL),
    }
}

pub fn msgsnd(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    if a[2] > LETTER_MAX {
        return Err(-EINVAL);
    }
    let kind = i64::from_le_bytes(user(lx, root, a[1], 8, false).ok_or(-EFAULT)?.try_into().unwrap());
    if kind < 1 {
        return Err(-EINVAL);
    }
    let i = find(queues(), lx, a[0])?;
    queues()[i].head.may(2)?;
    loop {
        // (Its bytes again each time: they may change while it waits.)
        let data = user(lx, root, a[1] + 8, a[2], false).ok_or(-EFAULT)?;
        let q = &mut queues()[i];
        if q.letters.bytes + a[2] <= q.most && q.letters.add(buffer(q), kind, data) {
            (q.head.times[0], q.head.last[0]) = (now(), lx.leader);
            q.head.wake();
            return Ok(0);
        }
        if a[3] & IPC_NOWAIT != 0 {
            return Err(-EAGAIN);
        }
        wait(queue_head, i, None)?;
    }
}

pub fn msgrcv(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    const NOERROR: u64 = 0o10000;
    const EXCEPT: u64 = 0o20000;
    const COPY: u64 = 0o40000;
    let (size, kind, flags) = (a[2], a[3] as i64, a[4]);
    if (size as i64) < 0 {
        return Err(-EINVAL);
    }
    if flags & COPY != 0 && (flags & EXCEPT != 0 || flags & IPC_NOWAIT == 0) {
        return Err(-EINVAL);
    }
    let want = match kind {
        n if flags & COPY != 0 => Want::Nth(n as u64),
        0 => Want::First,
        k if k < 0 => Want::UpTo(k.checked_neg().unwrap_or(i64::MAX)),
        k if flags & EXCEPT != 0 => Want::Not(k),
        k => Want::Kind(k),
    };
    let i = find(queues(), lx, a[0])?;
    queues()[i].head.may(4)?;
    loop {
        let q = &mut queues()[i];
        let buf = buffer(q);
        if let Some((at, kind, data)) = q.letters.find(buf, want) {
            if data.len() as u64 > size && flags & NOERROR == 0 {
                return Err(-E2BIG);
            }
            let n = data.len().min(size.min(LETTER_MAX) as usize);
            let to = user(lx, root, a[1], 8 + n as u64, true).ok_or(-EFAULT)?;
            to[..8].copy_from_slice(&kind.to_le_bytes());
            to[8..].copy_from_slice(&data[..n]);
            if flags & COPY == 0 {
                q.letters.remove(buf, at);
                (q.head.times[1], q.head.last[1]) = (now(), lx.leader);
                q.head.wake();
            }
            return Ok(n as i64);
        }
        if flags & IPC_NOWAIT != 0 {
            return Err(-ENOMSG);
        }
        wait(queue_head, i, None)?;
    }
}

/// Process `pid` ends: what it did with SEM_UNDO is undone.
pub fn ending(pid: u32) {
    for u in undos().iter_mut().filter(|u| u.pid == pid && pid != 0) {
        u.pid = 0;
        let s = &sets()[u.set];
        let sem = &mut sems(s)[u.num as usize];
        *sem = Sem { value: (sem.value as i32 + u.value).clamp(0, SEM_MAX) as u32, pid };
        s.head.wake();
    }
}

/// The task in `slot` waits for none of these any more.
pub fn ended(slot: usize) {
    waits()[slot] = (0, 0, false);
    for i in 0..MAX {
        set_head(i).waiters.remove(slot);
        queue_head(i).waiters.remove(slot);
    }
}

/// The last program with this view ended: so do its things.
pub fn forget(view: &View) {
    let scope = super::shm::scope(Some(view));
    for i in 0..MAX {
        if set_head(i).used && set_head(i).scope == scope {
            remove_set(i);
        }
        if queue_head(i).used && queue_head(i).scope == scope {
            remove_queue(i);
        }
        let s = &mut segments()[i];
        if s.head.used && s.head.scope == scope {
            if s.head.mode & DEST == 0 {
                memfd::drop(s.mem, s.gen);
            }
            s.head.used = false;
        }
    }
}

// A letter of the longest size fits an empty buffer, a segment a memfd.
const _: () = assert!(room(LETTER_MAX as usize) <= (QUEUE_PAGES * PAGE) as usize);
const _: () = assert!(SHM_BYTES == memfd::SIZE_MAX);
