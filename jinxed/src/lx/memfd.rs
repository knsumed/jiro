//! Memory with a file's face (`memfd_create`): pages several programs can
//! map at once (`MAP_SHARED`), and the Wayland compositor reads windows
//! from.
//!
//! A memfd's pages are its own, never a program's: a program maps them
//! `BORROWED`, so ending it or unmapping leaves them. They are taken when
//! first touched and given back only when the whole memfd goes (nothing
//! holds it: no file, no mapping, no socket carrying it, no compositor
//! pool). Shrinking it only moves its end; a mapping beyond the end keeps
//! its pages, so no page is ever freed while some program still sees it.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::{EBUSY, EFAULT, EINVAL, ENOMEM, EPERM};
use jinxed::linux::fds::Fd;
use jinxed::linux::PAGE;

use super::io::Seen;
use super::mem::{cstr, user};
use super::{Lx, IO_MAX};
use crate::process;

pub const MAX: usize = 256;
/// Kept for those that ask for one by name (Wayland windows...).
const NAMED: usize = 64;
/// Most bytes one memfd may hold (256 MiB).
pub const SIZE_MAX: u64 = 256 << 20;
/// Most pages all memfds may hold together (2 GiB; `RESERVE` is the real
/// limit of a smaller machine).
const TOTAL_MAX: u64 = 512 * 1024;
/// Free frames jinxed keeps for itself.
const RESERVE: u64 = 1024;
/// Frame numbers in one table frame.
const PER_TABLE: u64 = 512;
/// In a page's entry: a program wrote it since it was last on the disk
/// (only in a `tracked` one).
const DIRTY: u64 = 1;

pub const SEAL_SEAL: u32 = 1;
pub const SEAL_SHRINK: u32 = 2;
pub const SEAL_GROW: u32 = 4;
pub const SEAL_WRITE: u32 = 8;
/// No new writes or writable mappings; those already made stay.
pub const SEAL_FUTURE_WRITE: u32 = 0x10;
/// Its mode's exec bits are fixed (jinxed has none to change).
pub const SEAL_EXEC: u32 = 0x20;

/// Do `seals` forbid writing it (with `write`, or a new mapping)?
pub fn no_writes(seals: u32) -> bool {
    seals & (SEAL_WRITE | SEAL_FUTURE_WRITE) != 0
}

#[derive(Clone, Copy)]
struct Mem {
    /// A frame of table frames, each a frame of page frames (0: free).
    dir: u64,
    size: u64,
    /// Pages taken so far (tables included).
    pages: u64,
    seals: u32,
    gen: u16,
    /// Holds jinxed itself keeps (compositor pools, keymaps).
    kept: u16,
    /// Its pages are a file's (`shared`): the first write to each is told.
    tracked: bool,
    /// How many of them are `DIRTY`.
    dirty: u32,
}

static mut MEMS: [Mem; MAX] = [Mem { dir: 0, size: 0, pages: 0, seals: 0, gen: 0, kept: 0, tracked: false, dirty: 0 }; MAX];
static mut TOTAL: u64 = 0;

fn mems() -> &'static mut [Mem; MAX] {
    unsafe { &mut *addr_of_mut!(MEMS) }
}

fn total() -> &'static mut u64 {
    unsafe { &mut *addr_of_mut!(TOTAL) }
}

fn table(frame: u64) -> &'static mut [u64; 512] {
    // SAFETY: a frame of memfd tables, jinxed's own.
    unsafe { &mut *(process::frame_ptr(frame) as *mut [u64; 512]) }
}

fn get(id: u8, gen: u16) -> Option<&'static mut Mem> {
    mems().get_mut(id as usize).filter(|m| m.dir != 0 && m.gen == gen)
}

/// Pages all memfds hold.
pub fn pages() -> u64 {
    *total()
}

/// The current generation of memfd `id`, if it is in use.
pub fn gen_of(id: u8) -> Option<u16> {
    mems().get(id as usize).filter(|m| m.dir != 0).map(|m| m.gen)
}

pub fn room(n: u64) -> bool {
    *total() + n <= TOTAL_MAX && process::frames().free_count() >= RESERVE + n
}

/// A new, empty memfd.
pub fn new(size: u64) -> Result<(u8, u16), i64> {
    if size > SIZE_MAX {
        return Err(-EINVAL);
    }
    let id = mems().iter().position(|m| m.dir == 0).ok_or(-ENOMEM)?;
    if !room(1) {
        return Err(-ENOMEM);
    }
    let dir = process::frames().alloc().ok_or(-ENOMEM)?;
    *table(dir) = [0; 512];
    *total() += 1;
    let m = &mut mems()[id];
    let gen = m.gen.wrapping_add(1);
    *m = Mem { dir, size, pages: 1, seals: 0, gen, kept: 0, tracked: false, dirty: 0 };
    Ok((id as u8, gen))
}

/// `new`, after freeing what nothing holds any more if it must.
pub fn new_or_collect(size: u64) -> Result<(u8, u16), i64> {
    new(size).or_else(|_| {
        super::io::collect();
        new(size)
    })
}

/// The same for shared memory without a name: not the last ones.
pub fn new_unnamed(size: u64) -> Result<(u8, u16), i64> {
    let few = || mems().iter().filter(|m| m.dir == 0).count() <= NAMED;
    if few() {
        super::io::collect();
    }
    if few() { Err(-ENOMEM) } else { new_or_collect(size) }
}

/// `memfd_create`.
pub fn create(lx: &mut Lx, root: u64, name: u64, flags: u64) -> Result<i64, i64> {
    const CLOEXEC: u64 = 1;
    const ALLOW_SEALING: u64 = 2;
    const NOEXEC_SEAL: u64 = 8;
    const EXEC: u64 = 0x10;
    if flags & !(CLOEXEC | ALLOW_SEALING | NOEXEC_SEAL | EXEC) != 0 || flags & (NOEXEC_SEAL | EXEC) == NOEXEC_SEAL | EXEC {
        return Err(-EINVAL);
    }
    cstr(lx, root, name, &mut [0; 250]).map_err(|e| if e == -EFAULT { e } else { -EINVAL })?;
    let (id, gen) = new_or_collect(0)?;
    // MFD_NOEXEC_SEAL: sealable, and never executable (as Linux).
    if flags & NOEXEC_SEAL != 0 {
        mems()[id as usize].seals = SEAL_EXEC;
    } else if flags & ALLOW_SEALING == 0 {
        mems()[id as usize].seals = SEAL_SEAL;
    }
    match lx.fds.open(Fd::Mem { id, gen, pos: 0, ro: false }, flags & CLOEXEC != 0) {
        Some(fd) => Ok(fd),
        None => {
            super::io::collect();
            Err(-jinxed::linux::abi::EMFILE)
        }
    }
}

pub fn size(id: u8, gen: u16) -> Option<u64> {
    get(id, gen).map(|m| m.size)
}

/// The frame of page `n` of the memfd, taken (zeroed) if it is new and
/// `take` (only inside its size).
pub fn frame(id: u8, gen: u16, n: u64, take: bool) -> Option<u64> {
    let m = get(id, gen)?;
    if n >= SIZE_MAX / PAGE {
        return None;
    }
    let (t, i) = ((n / PER_TABLE) as usize, (n % PER_TABLE) as usize);
    let mut tf = table(m.dir)[t];
    if tf == 0 {
        if !take || n * PAGE >= m.size || !room(2) {
            return None;
        }
        tf = process::frames().alloc()?;
        *table(tf) = [0; 512];
        table(m.dir)[t] = tf;
        m.pages += 1;
        *total() += 1;
    }
    let f = table(tf)[i];
    if f != 0 {
        return Some(f & !DIRTY);
    }
    if !take || n * PAGE >= m.size || !room(1) {
        return None;
    }
    let f = process::user_frame()?;
    // SAFETY: a frame of its own, just taken.
    let page = unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(f), PAGE as usize) };
    if !super::shared::load(id, gen, n, page) {
        process::frames().free(f);
        return None;
    }
    table(tf)[i] = f;
    m.pages += 1;
    *total() += 1;
    Some(f)
}

/// The most bytes all may hold and how many of them are free, in pages,
/// for `statfs`.
pub fn space() -> (u64, u64) {
    let free = (TOTAL_MAX - *total()).min(process::frames().free_count().saturating_sub(RESERVE));
    (*total() + free, free)
}

/// Memfd `id` shows a file from now on, and stays until `drop`.
pub fn track(id: u8, gen: u16) {
    if let Some(m) = get(id, gen) {
        (m.tracked, m.kept) = (true, m.kept + 1);
    }
}

/// Must the first write to one of its pages be told (`mark`)?
pub fn tracked(id: u8, gen: u16) -> bool {
    get(id, gen).is_some_and(|m| m.tracked)
}

/// Page `n`, if it is in memory, was written by a program (`dirty`), or is
/// as the disk has it.
pub fn mark(id: u8, gen: u16, n: u64, dirty: bool) {
    let Some(m) = get(id, gen).filter(|_| n < SIZE_MAX / PAGE) else { return };
    let tf = table(m.dir)[(n / PER_TABLE) as usize];
    if tf == 0 {
        return;
    }
    let e = &mut table(tf)[(n % PER_TABLE) as usize];
    if *e == 0 || (*e & DIRTY != 0) == dirty {
        return;
    }
    *e ^= DIRTY;
    if dirty { m.dirty += 1 } else { m.dirty -= 1 }
}

/// The first page from `from` on that is `mark`ed dirty.
pub fn next_dirty(id: u8, gen: u16, from: u64) -> Option<u64> {
    let m = get(id, gen).filter(|m| m.dirty > 0)?;
    let mut n = from;
    while n < SIZE_MAX / PAGE {
        let tf = table(m.dir)[(n / PER_TABLE) as usize];
        if tf == 0 {
            n = (n / PER_TABLE + 1) * PER_TABLE;
            continue;
        }
        if table(tf)[(n % PER_TABLE) as usize] & DIRTY != 0 {
            return Some(n);
        }
        n += 1;
    }
    None
}

/// Its pages go, whatever they hold (no program may have one mapped).
pub fn empty(id: u8, gen: u16) {
    let Some(m) = get(id, gen) else { return };
    let mut gone = 0;
    for &tf in table(m.dir).iter().filter(|t| **t != 0) {
        for f in table(tf).iter_mut().filter(|f| **f != 0) {
            process::frames().free(core::mem::take(f) & !DIRTY);
            gone += 1;
        }
    }
    m.pages -= gone;
    m.dirty = 0;
    *total() = total().saturating_sub(gone);
}

/// Changes the memfd's size (`ftruncate`, `fallocate`, a write past its
/// end), as its seals allow. What shrinking cuts off stays (a program may
/// map it), so it is cleared: zeros are there if it grows again. That is
/// done `CLEAR` bytes at a time, and others run in between.
pub fn resize(id: u8, gen: u16, to: u64) -> Result<(), i64> {
    resize_by(id, gen, to, 4 << 20)
}

/// The same, all at once: for who holds what may be gone after a turn of
/// the others.
pub fn resize_now(id: u8, gen: u16, to: u64) -> Result<(), i64> {
    resize_by(id, gen, to, u64::MAX)
}

/// Clears `step` bytes at once at most, the others going on between.
fn resize_by(id: u8, gen: u16, to: u64, step: u64) -> Result<(), i64> {
    if to > SIZE_MAX {
        return Err(-jinxed::linux::abi::EFBIG);
    }
    let mut from = size(id, gen).ok_or(-EINVAL)?;
    loop {
        // Again each time: it may be gone, or sealed.
        let m = get(id, gen).ok_or(-EINVAL)?;
        if (to < m.size && m.seals & SEAL_SHRINK != 0) || (to > m.size && m.seals & SEAL_GROW != 0) {
            return Err(-EPERM);
        }
        let next = from.saturating_sub(step).max(to);
        m.size = next;
        if next >= from {
            return Ok(());
        }
        // To the end of the last page, where a mapping may have written.
        for page in next / PAGE..from.div_ceil(PAGE) {
            if let Some(f) = frame(id, gen, page, false) {
                let off = next.saturating_sub(page * PAGE) as usize;
                // SAFETY: the memfd's own frame, inside it.
                unsafe { process::frame_ptr(f).add(off).write_bytes(0, PAGE as usize - off) };
            }
        }
        if next == to {
            return Ok(());
        }
        from = next;
        crate::sched::yield_now();
    }
}

/// Zeros for the bytes from `from` to `to`, of the pages there are.
pub fn clear(id: u8, gen: u16, from: u64, to: u64) {
    let mut at = from;
    while at < to {
        let n = (PAGE - at % PAGE).min(to - at);
        if let Some(f) = frame(id, gen, at / PAGE, false) {
            // SAFETY: the memfd's own frame, inside it.
            unsafe { core::ptr::write_bytes(process::frame_ptr(f).add((at % PAGE) as usize), 0, n as usize) };
        }
        at += n;
    }
}

/// `F_ADD_SEALS`; `writable_maps` tells whether some program maps it
/// writable (then it can't be sealed against writing).
pub fn add_seals(id: u8, gen: u16, seals: u32, writable_maps: bool) -> Result<i64, i64> {
    let m = get(id, gen).ok_or(-EINVAL)?;
    if seals & !(SEAL_SEAL | SEAL_SHRINK | SEAL_GROW | SEAL_WRITE | SEAL_FUTURE_WRITE | SEAL_EXEC) != 0 {
        return Err(-EINVAL);
    }
    if m.seals & SEAL_SEAL != 0 {
        return Err(-EPERM);
    }
    if seals & SEAL_WRITE != 0 && writable_maps {
        return Err(-EBUSY);
    }
    m.seals |= seals;
    Ok(0)
}

pub fn seals(id: u8, gen: u16) -> u32 {
    get(id, gen).map_or(0, |m| m.seals)
}

/// Copies between the memfd at byte `at` and `buf` (into the memfd if
/// `into`); stops at its end. Returns the bytes moved.
pub fn copy(id: u8, gen: u16, at: u64, buf: &mut [u8], into: bool) -> usize {
    let Some(size) = size(id, gen) else { return 0 };
    let mut done = 0;
    while done < buf.len() && at + (done as u64) < size {
        let pos = at + done as u64;
        let off = (pos % PAGE) as usize;
        let n = (PAGE as usize - off).min(buf.len() - done).min((size - pos) as usize);
        match frame(id, gen, pos / PAGE, into) {
            Some(f) => {
                // SAFETY: the memfd's own frame, inside it.
                let page = unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(f).add(off), n) };
                if into {
                    page.copy_from_slice(&buf[done..done + n]);
                } else {
                    buf[done..done + n].copy_from_slice(page);
                }
            }
            None if into => break,
            None => buf[done..done + n].fill(0),
        }
        done += n;
    }
    done
}

/// `read` (or `pread`) of a memfd at `pos`.
pub fn read(lx: &mut Lx, root: u64, id: u8, gen: u16, pos: u64, buf: u64, len: u64) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    let dest = user(lx, root, buf, len, true).ok_or(-EFAULT)?;
    Ok(copy(id, gen, pos, dest, false) as i64)
}

/// `write` of a memfd at `pos`, growing it as needed.
pub fn write(lx: &mut Lx, root: u64, id: u8, gen: u16, pos: u64, buf: u64, len: u64) -> Result<i64, i64> {
    let len = len.min(IO_MAX);
    if no_writes(seals(id, gen)) {
        return Err(-EPERM);
    }
    let end = pos.checked_add(len).ok_or(-EINVAL)?;
    if end > size(id, gen).ok_or(-EINVAL)? {
        resize(id, gen, end)?;
    }
    let src = user(lx, root, buf, len, false).ok_or(-EFAULT)?;
    // Pieces through a stack buffer: the program's pages and the memfd's
    // may be the same frames.
    let mut piece = [0u8; 512];
    let mut done = 0;
    while done < src.len() {
        let n = (src.len() - done).min(piece.len());
        piece[..n].copy_from_slice(&src[done..done + n]);
        let k = copy(id, gen, pos + done as u64, &mut piece[..n], true);
        done += k;
        if k < n {
            break;
        }
    }
    if done == 0 && len > 0 {
        return Err(-ENOMEM);
    }
    Ok(done as i64)
}

/// jinxed keeps memfd `id` (a compositor pool, a keymap): it stays until
/// `drop`.
pub fn keep(id: u8, gen: u16) -> bool {
    match get(id, gen) {
        Some(m) => {
            m.kept += 1;
            true
        }
        None => false,
    }
}

/// How many holds jinxed has on it.
pub fn kept(id: u8, gen: u16) -> u16 {
    get(id, gen).map_or(0, |m| m.kept)
}

pub fn drop(id: u8, gen: u16) {
    if let Some(m) = get(id, gen) {
        m.kept = m.kept.saturating_sub(1);
    }
}

/// Frees the memfds nothing holds any more.
pub fn sweep(seen: &Seen) {
    for (id, m) in mems().iter_mut().enumerate() {
        if m.dir == 0 || m.kept > 0 || seen.mem(id) {
            continue;
        }
        let fa = process::frames();
        for &tf in table(m.dir).iter().filter(|t| **t != 0) {
            for &f in table(tf).iter().filter(|f| **f != 0) {
                fa.free(f & !DIRTY);
            }
            fa.free(tf);
        }
        fa.free(m.dir);
        *total() = total().saturating_sub(m.pages);
        *m = Mem { dir: 0, size: 0, pages: 0, seals: 0, gen: m.gen, kept: 0, tracked: false, dirty: 0 };
    }
}
