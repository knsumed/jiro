//! Files mapped shared by programs that may write them (`mmap` with
//! MAP_SHARED of a file open to be written): their pages are a memfd's,
//! filled from the file when first touched. Who reads or writes the file
//! (`process::files`, jsh) sees and changes them too. A program's first
//! write to a page is told (`memfd::mark`), and only pages so written go to
//! the file: with `msync`, `fsync`, `munmap`, and soon after the last
//! program that mapped it ended (`poll`).

use core::ptr::addr_of_mut;

use jinxed::fs::{self, Path};
use jinxed::linux::abi::{EINVAL, ENOMEM};
use jinxed::linux::opens::is_gone;
use jinxed::linux::vma::Kind;
use jinxed::linux::{page_up, PAGE};

use super::io::Seen;
use super::{files, mem, memfd, opens, Lx};
use crate::{process, sched};

const MAX: usize = 64;
/// Most pages written before others get a turn (1 MiB).
const PIECE: usize = 256;
/// Most files left to write before a program that maps one more must help.
const LEFT_MAX: usize = 4;

#[derive(Clone, Copy)]
struct Shared {
    path: Path,
    id: u8,
    gen: u16,
    /// Nobody maps it any more, but pages of it are still to be written.
    left: bool,
}

static mut ALL: [Option<Shared>; MAX] = [None; MAX];

fn all() -> &'static mut [Option<Shared>; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

pub fn paths() -> impl Iterator<Item = &'static mut Path> {
    all().iter_mut().flatten().map(|s| &mut s.path)
}

fn find(id: u8, gen: u16) -> Option<&'static mut Shared> {
    all().iter_mut().flatten().find(|s| (s.id, s.gen) == (id, gen))
}

/// The file whose pages memfd `id` holds, if it is one's.
pub fn path(id: u8, gen: u16) -> Option<Path> {
    find(id, gen).map(|s| s.path)
}

/// The memfd of the file at `path`, if it is mapped so.
pub fn of(path: &str) -> Option<(u8, u16)> {
    all().iter().flatten().find(|s| fs::same_path(s.path.as_str(), path)).map(|s| (s.id, s.gen))
}

/// The same, made now if it is not.
pub fn map(path: &Path) -> Result<(u8, u16), i64> {
    if let Some((id, gen)) = of(path.as_str()) {
        find(id, gen).unwrap().left = false;
        return Ok((id, gen));
    }
    let size = process::files().info(path.as_str()).map_err(files::errno)?.size as u64;
    if size > memfd::SIZE_MAX {
        return Err(-ENOMEM);
    }
    if all().iter().all(Option::is_some) {
        super::io::collect();
    }
    let free = all().iter().position(Option::is_none).ok_or(-ENOMEM)?;
    let (id, gen) = memfd::new_unnamed(size)?;
    memfd::track(id, gen);
    all()[free] = Some(Shared { path: *path, id, gen, left: false });
    Ok((id, gen))
}

/// Fills `page`, new and all zeros, with page `n` of the file memfd `id`
/// shows (nothing to do for any other memfd). False: it can't be read.
pub fn load(id: u8, gen: u16, n: u64, page: &mut [u8]) -> bool {
    let Some(s) = find(id, gen) else { return true };
    process::files().read(s.path.as_str(), (n * PAGE) as u32, page).is_some()
}

/// Copies between `buf`, the file's bytes from `at` on, and those of its
/// pages that are in memory (`into` them).
fn present(id: u8, gen: u16, at: u64, buf: &mut [u8], into: bool) {
    let mut done = 0;
    while done < buf.len() {
        let pos = at + done as u64;
        let n = ((PAGE - pos % PAGE) as usize).min(buf.len() - done);
        if memfd::frame(id, gen, pos / PAGE, false).is_some() {
            memfd::copy(id, gen, pos, &mut buf[done..done + n], into);
        }
        done += n;
    }
}

/// `buf` was read from `at` in the file at `path`: what programs wrote in
/// its pages since goes over it.
pub fn read(path: &str, at: u64, buf: &mut [u8]) {
    if let Some((id, gen)) = of(path) {
        present(id, gen, at, buf, false);
    }
}

/// `data` was written at `at` in the file at `path`.
pub fn wrote(path: &str, at: u64, data: &[u8]) {
    let Some((id, gen)) = of(path) else { return };
    resized(path);
    // Through a stack buffer: `data` may be in one of those very pages.
    let mut piece = [0u8; 512];
    for (k, part) in data.chunks(512).enumerate() {
        piece[..part.len()].copy_from_slice(part);
        present(id, gen, at + k as u64 * 512, &mut piece[..part.len()], true);
    }
}

/// `added` is at the end of the file at `path` now; `None`: all of it is
/// new, and its pages are read again when touched.
pub fn changed(path: &str, added: Option<&[u8]>) {
    let Some((id, gen)) = of(path) else { return };
    match added {
        Some(data) => {
            let size = process::files().info(path).map_or(0, |i| i.size as u64);
            wrote(path, size.saturating_sub(data.len() as u64), data);
        }
        None => {
            mem::unmap_shared(id, gen);
            memfd::empty(id, gen);
            resized(path);
        }
    }
}

/// The file at `path` may have another size now.
pub fn resized(path: &str) {
    if let (Some((id, gen)), Ok(i)) = (of(path), process::files().info(path)) {
        // One past what a memfd holds: the pages after that can't be had.
        let _ = memfd::resize_now(id, gen, (i.size as u64).min(memfd::SIZE_MAX));
    }
}

/// Writes up to `PIECE` of the pages of `s` that programs wrote, from page
/// `from` on. Returns where to go on, if there may be more.
fn flush(s: &Shared, from: u64) -> Result<Option<u64>, i64> {
    let size = process::files().info(s.path.as_str()).map_err(files::errno)?.size as u64;
    let (mut pages, mut n, mut next) = ([0u64; PIECE], 0, from);
    while let Some(p) = memfd::next_dirty(s.id, s.gen, next).filter(|_| n < PIECE) {
        pages[n] = p;
        (n, next) = (n + 1, p + 1);
    }
    let pages = &pages[..n];
    if n == 0 {
        return Ok(None);
    }
    // Written again after this, a page is told again.
    mem::protect_shared(s.id, s.gen, pages);
    let mut bytes = [0u8; PAGE as usize];
    for &p in pages {
        memfd::mark(s.id, s.gen, p, false);
        // (One past the end now has nowhere to go.)
        let len = size.saturating_sub(p * PAGE).min(PAGE) as usize;
        if len == 0 {
            continue;
        }
        memfd::copy(s.id, s.gen, p * PAGE, &mut bytes[..len], false);
        if let Err(e) = process::files().put(s.path.as_str(), (p * PAGE) as u32, &bytes[..len]) {
            memfd::mark(s.id, s.gen, p, true);
            return Err(files::errno(e));
        }
    }
    Ok((n == PIECE).then_some(next))
}

/// Writes what programs wrote in the pages of memfd `id`, if they are a
/// file's; the others have their turns meanwhile.
fn flush_all(id: u8, gen: u16) -> Result<(), i64> {
    let mut from = 0;
    while let Some(s) = find(id, gen).filter(|s| !lost(s)) {
        let s = *s;
        match flush(&s, from)? {
            Some(n) => from = n,
            None => break,
        }
        sched::yield_now();
    }
    Ok(())
}

/// A deleted file nobody can read any more once it is unmapped.
fn lost(s: &Shared) -> bool {
    is_gone(s.path.as_str()) && !opens::is_open(&s.path)
}

/// The file at `path` gets what programs wrote in its pages; `None`: every
/// file does.
pub fn write_back(path: Option<&Path>) -> Result<(), i64> {
    for i in 0..MAX {
        if let Some(s) = all()[i].filter(|s| path.is_none_or(|p| s.path == *p)) {
            flush_all(s.id, s.gen)?;
        }
    }
    Ok(())
}

/// The machine stops: every file gets it, at once.
pub fn write_all() {
    for s in all().iter().flatten() {
        let mut from = 0;
        while let Ok(Some(n)) = flush(s, from) {
            from = n;
        }
    }
}

/// The files mapped in `addr..end` get what was written there. True if
/// there was one.
pub fn settle(lx: &Lx, addr: u64, end: u64) -> Result<bool, i64> {
    let (mut at, mut some) = (addr, false);
    // Looked up again each time: other threads had their turns.
    while let Some(v) = lx.vmas.all().iter().filter(|v| v.start < end && at < v.end).min_by_key(|v| v.start).copied() {
        if let Kind::Shared { mem, gen, .. } = v.kind {
            if find(mem, gen).is_some() {
                flush_all(mem, gen)?;
                some = true;
            }
        }
        at = v.end;
    }
    Ok(some)
}

/// `msync(addr, len, flags)`.
pub fn msync(lx: &Lx, addr: u64, len: u64, flags: u64) -> Result<i64, i64> {
    const ASYNC: u64 = 1;
    const INVALIDATE: u64 = 2;
    const SYNC: u64 = 4;
    if addr % PAGE != 0 || flags & !(ASYNC | INVALIDATE | SYNC) != 0 || flags & (ASYNC | SYNC) == ASYNC | SYNC {
        return Err(-EINVAL);
    }
    let end = page_up(len).and_then(|l| addr.checked_add(l)).ok_or(-ENOMEM)?;
    if end > addr && !mem::in_areas(lx, addr, end - addr) {
        return Err(-ENOMEM);
    }
    if settle(lx, addr, end)? && flags & SYNC != 0 {
        process::files().sync().map_err(files::errno)?;
    }
    Ok(0)
}

/// Forgets the files nobody maps any more; those with pages still to be
/// written stay for `poll`. (Before `memfd::sweep`, which frees their pages.)
pub fn sweep(seen: &Seen) {
    for e in all().iter_mut() {
        let Some(s) = e else { continue };
        if seen.mem(s.id as usize) {
            s.left = false;
        } else if memfd::next_dirty(s.id, s.gen, 0).is_some() && !lost(s) {
            if !s.left {
                s.left = true;
                sched::wake_jsh();
            }
        } else {
            let s = e.take().unwrap();
            memfd::drop(s.id, s.gen);
            opens::dropped(&s.path);
        }
    }
}

/// Is there a file left to write (`poll`)?
pub fn due() -> bool {
    all().iter().flatten().any(|s| s.left)
}

/// Writes a piece of a file nobody maps any more, then gives the others a
/// turn. Called by jsh's task, and by programs in `room`.
pub fn poll() {
    let Some(s) = all().iter().flatten().find(|s| s.left).copied() else { return };
    let r = flush(&s, 0);
    if r.is_err() {
        // A disk that refuses, a stick taken out: nobody is left to be told.
        memfd::empty(s.id, s.gen);
    }
    if !matches!(r, Ok(Some(_))) {
        super::io::collect();
    }
    sched::yield_now();
}

/// Before one more file is mapped: ended programs must not leave them faster
/// than they are written.
pub fn room() {
    while all().iter().flatten().filter(|s| s.left).count() > LEFT_MAX || (due() && all().iter().all(Option::is_some)) {
        poll();
    }
}
