//! A Linux program's memory: pages that appear when first touched,
//! `brk`, `mmap`, `munmap`, `mprotect`, and checked access to it for the
//! system calls.

use jinxed::linux::abi::{EACCES, EBADF, EEXIST, EFAULT, EINVAL, ENODEV, ENOMEM, ENXIO, EPERM, O_ACCMODE, O_RDONLY, O_RDWR, O_WRONLY};
use jinxed::linux::elf::{PROT_EXEC, PROT_READ, PROT_WRITE};
use jinxed::linux::fds::Fd;
use jinxed::linux::jobs::{RLIMIT_AS, RLIMIT_DATA};
use jinxed::linux::vma::{Kind, Vma, VmaError};
use jinxed::linux::{in_user, page_down, page_up, BRK_MAX, MAX_PAGES, MMAP_END, PAGE, READ_IMPLIES_EXEC};
use jinxed::memory::paging::{PageTables, BORROWED, NO_EXEC, USER, WRITABLE};
use jinxed::tasks::Outcome;

use super::Lx;
use crate::process::{self, Identity};
use crate::{arch, cpus, sched};

/// Free frames jinxed keeps for itself: a Linux program never takes them.
const RESERVE: u64 = 1024;
/// Most pages of a file read at one fault.
const AHEAD: u64 = 8;

const MAP_SHARED: u64 = 0x01;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;

/// The rights a program asked for: what it reads is run too if its
/// `personality` says so.
pub fn with_exec(lx: &Lx, prot: u8) -> u8 {
    prot | if lx.persona & READ_IMPLIES_EXEC != 0 && prot & PROT_READ != 0 { PROT_EXEC } else { 0 }
}

/// Page flags for Linux rights. (On a CPU without NX, what is read is run.)
pub fn flags(prot: u8) -> u64 {
    if prot & (PROT_READ | PROT_WRITE | PROT_EXEC) == 0 {
        return 0; // jinxed's only: any touch faults
    }
    USER | if prot & PROT_WRITE != 0 { WRITABLE } else { 0 } | if prot & PROT_EXEC == 0 { NO_EXEC } else { 0 }
}

pub fn mapped(root: u64, page: u64) -> bool {
    PageTables::from_root(root).translate(&mut Identity, page).is_some()
}

pub fn set_flags(root: u64, page: u64, f: u64) {
    PageTables::from_root(root).set_flags(&mut Identity, page, f);
}

/// Maps a zeroed page; `Err` when the program may not have more memory.
/// The tables the page needs count as its memory too.
pub fn map_page(lx: &mut Lx, root: u64, page: u64, f: u64) -> Result<(), ()> {
    map_filled(lx, root, page, f, |b| b.fill(0))
}

/// The bytes of a frame for a program's page.
fn frame_bytes(frame: u64) -> &'static mut [u8; PAGE as usize] {
    // SAFETY: a frame of `alloc_user`, reached through jinxed's own mapping;
    // callers use one at a time.
    unsafe { &mut *(process::frame_ptr(frame) as *mut [u8; PAGE as usize]) }
}

/// `map_page` with what `fill` writes in all of it. Before it is mapped: from
/// then on another thread reads it, and could read what another program had
/// there.
fn map_filled(lx: &mut Lx, root: u64, page: u64, f: u64, fill: impl FnOnce(&mut [u8; PAGE as usize])) -> Result<(), ()> {
    // The page and at most three new tables.
    if super::group_pages(lx) + 4 > MAX_PAGES || process::frames().free_count() < RESERVE + 4 {
        return Err(());
    }
    let fa = process::frames();
    let frame = fa.alloc_user().ok_or(())?;
    fill(frame_bytes(frame));
    let before = fa.free_count();
    if PageTables::from_root(root).map(&mut Identity, fa, page, frame, f).is_err() {
        fa.free(frame);
        return Err(());
    }
    lx.pages += 1 + before.saturating_sub(fa.free_count());
    lx.peak = lx.peak.max(lx.pages);
    Ok(())
}

/// Maps page `n` of a memfd (taken now if new) at `page`: the frame stays
/// the memfd's. Only the tables count as the program's memory. `Err` if
/// the memfd has no such page (past its end) or memory ran out.
/// Most pages of memfds a program has in its tables: what goes through them
/// all (`munmap`, `mprotect`, `fork`) stays short.
const SHOWN_MAX: u64 = 4 * MAX_PAGES;

fn map_borrowed(lx: &mut Lx, root: u64, page: u64, mem: u8, gen: u16, n: u64, f: u64) -> Result<(), Missing> {
    if lx.shown >= SHOWN_MAX || super::group_pages(lx) + 3 > MAX_PAGES || process::frames().free_count() < RESERVE + 4 {
        return Err(Missing::Memory);
    }
    let frame = super::memfd::frame(mem, gen, n, true).ok_or_else(|| if super::memfd::room(2) { Missing::Page } else { Missing::Memory })?;
    let fa = process::frames();
    let before = fa.free_count();
    PageTables::from_root(root).map(&mut Identity, fa, page, frame, f | BORROWED).map_err(|_| Missing::Memory)?;
    lx.pages += before.saturating_sub(fa.free_count());
    lx.shown += 1;
    Ok(())
}

/// Maps at `page` a page of the program's own holding page `n` of a memfd
/// as it is now (zeros past its end): a private mapping written to.
fn own_copy(lx: &mut Lx, root: u64, page: u64, mem: u8, gen: u16, n: u64, prot: u8) -> Result<(), Missing> {
    map_filled(lx, root, page, flags(prot), |b| {
        b.fill(0);
        super::memfd::copy(mem, gen, n * PAGE, b, false);
    })
    .map_err(|_| Missing::Memory)
}

/// The program writes page `page` of area `v`, mapped but read-only: a
/// page shared by `fork`, or one of a private memfd area that shows the
/// memfd's own. It gets its copy now (copy on write). Or a page of a file
/// mapped shared: `shared` must write it back. False if `page` is none of
/// these.
fn copy_on_write(lx: &mut Lx, root: u64, page: u64, v: Vma) -> Result<bool, Missing> {
    let mut t = PageTables::from_root(root);
    let e = t.entry_flags(&mut Identity, page)[3];
    if v.prot & PROT_WRITE == 0 || e & WRITABLE != 0 {
        return Ok(false);
    }
    // A file's page, written for the first time since the disk has it.
    if let Some((mem, gen, n)) = v.kind.shared_page(page).filter(|p| super::memfd::tracked(p.0, p.1)) {
        super::memfd::mark(mem, gen, n, true);
        set_flags(root, page, flags(v.prot));
        cpus::flush_page(root, page);
        return Ok(true);
    }
    if e & BORROWED == 0 {
        let fa = process::frames();
        if fa.free_count() < RESERVE {
            return Err(Missing::Memory);
        }
        t.own_page(&mut Identity, fa, page, flags(v.prot), |old, new| frame_bytes(new).copy_from_slice(frame_bytes(old))).map_err(|_| Missing::Memory)?;
    } else {
        let Some((mem, gen, n)) = v.kind.private_page(page) else { return Ok(false) };
        t.unmap_entry(&mut Identity, page);
        lx.shown = lx.shown.saturating_sub(1);
        own_copy(lx, root, page, mem, gen, n, v.prot)?;
    }
    // Another thread may read what was there on another CPU.
    cpus::flush_page(root, page);
    Ok(true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Missing {
    Memory,
    /// Shared memory with nothing there (past the memfd's end).
    Page,
}

/// Makes the missing page at `page` of area `v` (`write`: the touch
/// writes it).
fn fill(lx: &mut Lx, root: u64, page: u64, v: Vma, write: bool) -> Result<(), Missing> {
    if let Kind::File { file, base } = v.kind {
        return fill_from_file(lx, root, page, v, file, base);
    }
    if let Some((mem, gen, n)) = v.kind.private_page(page) {
        // Read: the memfd's page, never writable. Written: a copy.
        if !write {
            return map_borrowed(lx, root, page, mem, gen, n, flags(v.prot) & !WRITABLE);
        }
        return own_copy(lx, root, page, mem, gen, n, v.prot);
    }
    match v.kind.shared_page(page) {
        Some((mem, gen, n)) if super::memfd::tracked(mem, gen) && !write => map_borrowed(lx, root, page, mem, gen, n, flags(v.prot) & !WRITABLE),
        Some((mem, gen, n)) => {
            map_borrowed(lx, root, page, mem, gen, n, flags(v.prot))?;
            super::memfd::mark(mem, gen, n, super::memfd::tracked(mem, gen));
            Ok(())
        }
        None => map_page(lx, root, page, flags(v.prot)).map_err(|_| Missing::Memory),
    }
}

/// A page of a mapped file, read now (zeros past the file's end in its last one), and a
/// few after it while memory is plenty: programs mostly read on.
fn fill_from_file(lx: &mut Lx, root: u64, page: u64, v: Vma, file: u16, base: u64) -> Result<(), Missing> {
    let path = super::mapped::path(file).filter(|p| !jinxed::fs::is_private(p.as_str()));
    let (Some(path), Ok(from)) = (path, u32::try_from(page.wrapping_sub(base))) else {
        return map_page(lx, root, page, flags(v.prot)).map_err(|_| Missing::Memory);
    };
    let mut pages = 1;
    if process::frames().free_count() > 16 * RESERVE && super::group_pages(lx) < MAX_PAGES / 2 {
        while pages < AHEAD && page + pages * PAGE < v.end && !mapped(root, page + pages * PAGE) {
            pages += 1;
        }
    }
    let room = read_room().ok_or(Missing::Memory)?;
    let read = process::files().read(path.as_str(), from, &mut room[..(pages * PAGE) as usize]);
    // A stick taken out, a disk that fails: no zeros in place of its code or
    // data.
    if read.is_none() {
        return Err(Missing::Page);
    }
    let bytes = &room[..read.unwrap_or(0)];
    for k in 0..pages {
        let part = bytes.get((k * PAGE) as usize..).unwrap_or(&[]);
        if part.is_empty() {
            // Past the file's end: nothing is there (SIGBUS).
            if k == 0 {
                return Err(Missing::Page);
            }
            break;
        }
        let filled = map_filled(lx, root, page + k * PAGE, flags(v.prot), |dest| {
            let n = part.len().min(dest.len());
            dest[..n].copy_from_slice(&part[..n]);
            dest[n..].fill(0);
        });
        match filled {
            Ok(()) => {}
            Err(()) if k == 0 => return Err(Missing::Memory),
            Err(()) => break,
        }
    }
    Ok(())
}

/// `AHEAD` pages to read files into, taken once (`None`: no memory).
fn read_room() -> Option<&'static mut [u8]> {
    static mut ROOM: u64 = 0;
    // SAFETY: jinxed runs one task at a time and a fault does not wait: one
    // user. The frames are its own, identity-mapped.
    unsafe {
        if ROOM == 0 {
            ROOM = process::frames().alloc_contiguous(AHEAD)?;
        }
        Some(core::slice::from_raw_parts_mut(ROOM as *mut u8, (AHEAD * PAGE) as usize))
    }
}

/// Unmaps and frees the pages of `[start, start + len)` that exist, and
/// the tables left empty. Only mapped pages cost time. No CPU knows them any
/// more once this returns.
fn free_pages(lx: &mut Lx, root: u64, start: u64, len: u64) {
    let mut t = PageTables::from_root(root);
    let end = start.saturating_add(len);
    // Another thread may still write a page until all CPUs forgot it, and a
    // free frame holds the way to the next one: not free before that.
    let mut gone = [0u64; 128];
    let mut n = 0;
    let forget = |gone: &[u64]| {
        cpus::flush(root);
        gone.iter().for_each(|f| process::frames().free(*f));
    };
    let mut next = t.next_mapped(&mut Identity, start, end);
    if next.is_none() {
        return;
    }
    while let Some(page) = next {
        if let Some(frame) = t.unmap(&mut Identity, page) {
            if n == gone.len() {
                forget(&gone);
                n = 0;
            }
            gone[n] = frame;
            n += 1;
            lx.pages = lx.pages.saturating_sub(1);
        } else {
            lx.shown = lx.shown.saturating_sub(1);
        }
        next = t.next_mapped(&mut Identity, page + PAGE, end);
        // Its table, once nothing more of it goes.
        if next.is_none_or(|n| n >> 21 != page >> 21) {
            let tables = t.prune(&mut Identity, process::frames(), page);
            lx.pages = lx.pages.saturating_sub(tables);
        }
    }
    forget(&gone[..n]);
}

/// The areas that show memfd `id`, of every program, with its tables.
fn areas_of(id: u8, gen: u16) -> impl Iterator<Item = (&'static mut Lx, u64, Vma, u64)> {
    super::all_mut().filter_map(|(at, _)| Some((at, sched::root_of(at)?))).flat_map(move |(at, root)| {
        super::signal::lx_at(at).vmas.all().iter().filter_map(move |v| match v.kind {
            Kind::Shared { mem, gen: g, base, .. } if (mem, g) == (id, gen) => Some((super::signal::lx_at(at), root, *v, base)),
            _ => None,
        })
    })
}

/// Pages `pages` of memfd `id` may only be read, till a program writes them
/// again (`copy_on_write`).
pub fn protect_shared(id: u8, gen: u16, pages: &[u64]) {
    for (_, root, v, base) in areas_of(id, gen) {
        for page in pages.iter().map(|n| base.wrapping_add(n * PAGE)).filter(|p| (v.start..v.end).contains(p)) {
            set_flags(root, page, flags(v.prot) & !WRITABLE);
        }
        cpus::flush(root);
    }
}

/// No program has a page of memfd `id` any more, till it touches it again.
pub fn unmap_shared(id: u8, gen: u16) {
    for (lx, root, v, _) in areas_of(id, gen) {
        free_pages(lx, root, v.start, v.end - v.start);
    }
}

/// A page fault in a Linux program: true if it touched memory it may use
/// for the first time (now mapped), false if it must end.
pub fn page_fault(addr: u64, error: u64) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let _jinxed = crate::cputime::enter();
    let write = error & 2 != 0;
    let Some(v) = lx.vmas.find(addr) else { return false };
    if !jinxed::linux::elf::may_fault(v.prot, error) {
        return false;
    }
    let page = page_down(addr);
    let done = if mapped(s.root, page) {
        let e = PageTables::from_root(s.root).entry_flags(&mut Identity, page)[3];
        // By the program itself (4), not QEMU's SMAP at its `iretq`.
        if error & 4 != 0 && e & USER != 0 && (!write || e & WRITABLE != 0) && (error & 16 == 0 || e & NO_EXEC == 0) {
            // Another thread did what it takes, on another CPU, since this
            // one looked: it is to look again.
            arch::invlpg(page);
            Ok(true)
        } else if write {
            // A write to a page that is shared gets a copy; anything else
            // broke the page's rights.
            copy_on_write(lx, s.root, page, v)
        } else {
            Ok(false)
        }
    } else {
        fill(lx, s.root, page, v, write).map(|_| true)
    };
    match done {
        Ok(done) => done,
        Err(Missing::Page) => false,
        Err(Missing::Memory) => sched::end_process(Outcome::OutOfMemory),
    }
}

/// Did the running program fault where it may touch, but past the end of the
/// file that is mapped there (SIGBUS)?
pub fn past_end(lx: &Lx, addr: u64, error: u64) -> bool {
    error & 1 == 0 && lx.vmas.find(addr).is_some_and(|v| jinxed::linux::elf::may_fault(v.prot, error))
}

/// The area behind `addr` in the running Linux program and, for a mapped
/// file, the file (for crash reports).
pub fn area_at(addr: u64) -> Option<(Vma, Option<jinxed::fs::Path>)> {
    let (_, lx) = super::current()?;
    let v = lx.vmas.find(addr)?;
    let file = match v.kind {
        Kind::File { file, .. } => super::mapped::path(file),
        _ => None,
    };
    Some((v, file))
}

/// Copies the running Linux program's bytes at `addr` into `out` if they
/// are in its areas and their pages are there; makes no page (for crash
/// reports, which must not fault in the kernel).
pub fn peek(addr: u64, out: &mut [u8]) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let len = out.len() as u64;
    if len == 0 || !lx.vmas.covers(addr, len, false) {
        return false;
    }
    let mut page = page_down(addr);
    while page < addr + len {
        if !mapped(s.root, page) {
            return false;
        }
        page += PAGE;
    }
    arch::open_user();
    // SAFETY: user pages of the loaded tables, present (checked above).
    unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

/// `len` bytes of the program's memory at `addr`, if it may read them (or
/// write them). Missing pages are made now. They stay there until others run
/// (`sched::yield_now`, a wait), but its other threads may write them all the
/// time: nothing in them is what it was a moment ago. What is checked and
/// then used is read once, with `bytes` or `cstr`.
pub fn user(lx: &mut Lx, root: u64, addr: u64, len: u64, write: bool) -> Option<&'static mut [u8]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !lx.vmas.covers(addr, len, write) {
        return None;
    }
    let mut page = page_down(addr);
    while page < addr + len {
        let v = lx.vmas.find(page.max(addr))?;
        let done = if !mapped(root, page) {
            fill(lx, root, page, v, write)
        } else if write {
            // jinxed writes for the program: a page it shares is copied
            // first, as if the program wrote it.
            copy_on_write(lx, root, page, v).map(|_| ())
        } else {
            Ok(())
        };
        match done {
            Ok(()) => {}
            Err(Missing::Page) => return None,
            Err(Missing::Memory) => sched::end_process(Outcome::OutOfMemory),
        }
        page += PAGE;
    }
    arch::open_user();
    // SAFETY: inside the program's areas, mapped, in the loaded space.
    Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len as usize) })
}

/// Copies between `buf` and the memory of program `lx` (not the running one,
/// maybe) at `addr`: how many bytes could be. `force`: a tracer's, which also
/// writes what the program may only read, in a copy of the page that is the
/// program's own (a breakpoint in its code).
pub fn other(lx: &mut Lx, root: u64, addr: u64, buf: &mut [u8], write: bool, force: bool) -> usize {
    let mut done = 0;
    while done < buf.len() {
        let Some(at) = addr.checked_add(done as u64) else { break };
        let Some(v) = lx.vmas.find(at) else { break };
        let page = page_down(at);
        let shared = v.kind.shared_page(page).is_some();
        if !jinxed::linux::elf::may_touch(v.prot, write) && !(force && v.prot != 0 && !(write && shared)) {
            break;
        }
        let own = Vma { prot: v.prot | if write { PROT_WRITE } else { 0 }, ..v };
        if !mapped(root, page) && fill(lx, root, page, own, write).is_err() || write && copy_on_write(lx, root, page, own).is_err() {
            break;
        }
        if own.prot != v.prot {
            set_flags(root, page, flags(v.prot));
        }
        let Some(frame) = PageTables::from_root(root).translate(&mut Identity, page) else { break };
        let from = (at - page) as usize;
        let n = (PAGE as usize - from).min(buf.len() - done);
        let bytes = &mut frame_bytes(page_down(frame))[from..from + n];
        let part = &mut buf[done..done + n];
        if write { bytes.copy_from_slice(part) } else { part.copy_from_slice(bytes) }
        done += n;
    }
    // Its threads may run, here and on other CPUs.
    if write {
        cpus::flush(root);
    }
    done
}

/// Copies the bytes of the program at `addr` into `out`; false if it may not
/// read them all.
pub fn read_into(lx: &mut Lx, root: u64, addr: u64, out: &mut [u8]) -> bool {
    let Some(from) = user(lx, root, addr, out.len() as u64, false) else { return false };
    out.copy_from_slice(from);
    // SAFETY: does nothing. The compiler must take it that memory changed, so
    // it can't look at the program's again in place of the copy.
    unsafe { core::arch::asm!("", options(nostack, preserves_flags)) };
    true
}

/// `N` bytes of the program at `addr` as they are now.
pub fn bytes<const N: usize>(lx: &mut Lx, root: u64, addr: u64) -> Option<[u8; N]> {
    let mut b = [0; N];
    read_into(lx, root, addr, &mut b).then_some(b)
}

/// A NUL-ended string of the program, copied into `buf` with its NUL and
/// given without.
pub fn cstr<'a>(lx: &mut Lx, root: u64, addr: u64, buf: &'a mut [u8]) -> Result<&'a [u8], i64> {
    let efault = -jinxed::linux::abi::EFAULT;
    let mut len = 0;
    while len < buf.len() {
        let at = addr.checked_add(len as u64).ok_or(efault)?;
        let part = &mut buf[len..];
        let n = part.len().min((page_down(at) + PAGE - at) as usize);
        if !read_into(lx, root, at, &mut part[..n]) {
            return Err(efault);
        }
        if let Some(i) = part[..n].iter().position(|c| *c == 0) {
            return Ok(&buf[..len + i]);
        }
        len += n;
    }
    Err(-jinxed::linux::abi::ENAMETOOLONG)
}

/// `brk`: the end of the heap after the image.
pub fn brk(lx: &mut Lx, root: u64, want: u64) -> u64 {
    // An i386 program's heap stops below its mmap window.
    let max = if lx.compat { jinxed::linux::MMAP32_BASE } else { lx.brk_start + BRK_MAX };
    if want < lx.brk_start || want > max {
        return lx.brk;
    }
    let (old_end, new_end) = (page_up(lx.brk).unwrap_or(lx.brk), page_up(want).unwrap_or(want));
    if new_end > old_end {
        if !may_grow(lx, new_end - old_end, true, (0, 0)) || lx.vmas.add(old_end, new_end - old_end, with_exec(lx, PROT_READ | PROT_WRITE), Kind::Brk).is_err() {
            return lx.brk;
        }
    } else if new_end < old_end {
        if lx.vmas.remove(new_end, old_end - new_end, |_, _| {}).is_err() {
            return lx.brk;
        }
        free_pages(lx, root, new_end, old_end - new_end);
    }
    lx.brk = want;
    want
}

fn vma_err(e: VmaError) -> i64 {
    match e {
        VmaError::Bad => -EINVAL,
        _ => -ENOMEM,
    }
}

/// Takes `[addr, addr + len)` out of the areas and frees its pages.
fn unmap(lx: &mut Lx, root: u64, addr: u64, len: u64) -> Result<(), i64> {
    let mut pieces = [(0u64, 0u64); 8];
    let mut n = 0;
    let mut more = false;
    let end = addr.saturating_add(len);
    let held = lx.vmas.all().iter().any(|v| v.start < end && addr < v.end && (v.kind.memfd().is_some() || super::opens::is_gone_area(v)));
    lx.vmas
        .remove(addr, len, |s, l| {
            if n < pieces.len() {
                pieces[n] = (s, l);
                n += 1;
            } else {
                more = true;
            }
        })
        .map_err(vma_err)?;
    if more {
        free_pages(lx, root, addr, len);
    } else {
        for &(s, l) in &pieces[..n] {
            free_pages(lx, root, s, l);
        }
    }
    // This may have been the last hold on shared memory or a deleted file.
    if held {
        super::io::collect();
    }
    Ok(())
}

/// May the program have `len` bytes of areas more (`own`: private ones it
/// writes), in place of what is in `over`, by its RLIMIT_AS and RLIMIT_DATA?
/// (As it starts they tell the memory there is, which counts pages touched.)
fn may_grow(lx: &Lx, len: u64, own: bool, over: (u64, u64)) -> bool {
    let full = |which: usize, own_only: bool| {
        let most = super::jobs::of(lx).limits[which][0];
        let counts = |v: &&Vma| !own_only || (v.prot & PROT_WRITE != 0 && !matches!(v.kind, Kind::Shared { .. } | Kind::Stack));
        most < MAX_PAGES * PAGE && {
            let has: u64 = lx.vmas.all().iter().filter(counts).map(|v| v.end - v.start - v.end.min(over.1).saturating_sub(v.start.max(over.0))).sum();
            has + len > most
        }
    };
    !(full(RLIMIT_AS, false) || own && full(RLIMIT_DATA, true))
}

pub fn mmap(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (addr, len, prot, fl, fd, mut off) = (a[0], a[1], with_exec(lx, (a[2] & 7) as u8), a[3], a[4] as i32 as i64, a[5]);
    if len == 0 || off % PAGE != 0 {
        return Err(-EINVAL);
    }
    // MAP_SHARED_VALIDATE: it wants to hear of a flag that is not known.
    const KNOWN: u64 = 0x17_f973;
    if fl & 0xf == 3 && fl & !KNOWN != 0 {
        return Err(-jinxed::linux::abi::EOPNOTSUPP);
    }
    let len = page_up(len).filter(|l| *l <= MMAP_END).ok_or(-ENOMEM)?;
    if fl & (MAP_SHARED | MAP_ANONYMOUS) == MAP_SHARED {
        super::shared::room();
    }
    // What the pages hold: zeros, a file read now, or a memfd. A file mapped
    // shared: `to_share`, and whether only to read, and whether it must be.
    let mut to_share = None;
    let mut shared = None;
    let mut private_mem = None;
    let file = if fl & MAP_ANONYMOUS != 0 {
        None
    } else {
        match lx.fds.get(fd) {
            // A sound's ring. What is at the other places can be asked for
            // (SYNC_PTR).
            Some(Fd::Pcm { id, gen, .. }) => {
                let (mem, gen) = super::snd::ring(*id, *gen).filter(|_| off == 0 && fl & MAP_SHARED != 0).ok_or(-ENXIO)?;
                if super::memfd::size(mem, gen).is_none_or(|size| len > size) {
                    return Err(-EINVAL);
                }
                shared = Some((mem, gen, false));
                None
            }
            Some(Fd::Drm { id, gen, .. }) => {
                let (mem, gen, at) = super::drm::mapping(*id, *gen, off, len).and_then(|m| if fl & MAP_SHARED != 0 { Ok(m) } else { Err(-EINVAL) })?;
                (off, shared) = (at, Some((mem, gen, false)));
                None
            }
            Some(&mut Fd::Camera { open, .. }) => {
                let (mem, gen) = super::video::mapping(open, off, len).and_then(|m| if fl & MAP_SHARED != 0 { Ok(m) } else { Err(-EINVAL) })?;
                (off, shared) = (0, Some((mem, gen, false)));
                None
            }
            Some(Fd::Mem { id, gen, ro, .. }) => {
                let (id, gen, ro) = (*id, *gen, *ro);
                if off.checked_add(len).is_none_or(|e| e > super::memfd::SIZE_MAX) {
                    return Err(-EINVAL);
                }
                if fl & MAP_SHARED != 0 {
                    if prot & PROT_WRITE != 0 && ro {
                        return Err(-EACCES);
                    }
                    if prot & PROT_WRITE != 0 && super::memfd::no_writes(super::memfd::seals(id, gen)) {
                        return Err(-EPERM);
                    }
                    shared = Some((id, gen, ro));
                } else {
                    private_mem = Some((id, gen));
                }
                None
            }
            Some(Fd::File { open }) => {
                let super::opens::Open { path, flags, .. } = *super::opens::get(*open);
                if jinxed::linux::procfs::is_made(path.as_str()) {
                    return Err(-ENODEV);
                }
                let access = flags & O_ACCMODE;
                let (write, is_shared) = (prot & PROT_WRITE != 0, fl & MAP_SHARED != 0);
                if access == O_WRONLY || (is_shared && write && access == O_RDONLY) {
                    return Err(-EACCES);
                }
                // One only read shows the file as it is now, unless a
                // program that writes it has it mapped too.
                if is_shared && (access == O_RDWR || super::shared::of(path.as_str()).is_some()) {
                    to_share = Some((path, access == O_RDONLY, write));
                }
                Some(path)
            }
            Some(_) => return Err(-ENODEV),
            None => return Err(-EBADF),
        }
    };
    let fixed = fl & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
    if !may_grow(lx, len, prot & PROT_WRITE != 0 && fl & MAP_SHARED == 0, if fixed { (addr, addr.saturating_add(len)) } else { (0, 0) }) {
        return Err(-ENOMEM);
    }
    let at = if fixed {
        if addr % PAGE != 0 || !in_user(addr, len) {
            return Err(-EINVAL);
        }
        if fl & MAP_FIXED_NOREPLACE != 0 && !lx.vmas.all().iter().all(|v| v.end <= addr || v.start >= addr + len) {
            return Err(-EEXIST);
        }
        unmap(lx, root, addr, len)?;
        addr
    } else {
        // Where it would like it, if that is free.
        let hint = page_down(addr);
        let top = if lx.compat { 1 << 32 } else { MMAP_END };
        let free = || in_user(hint, len) && hint + len <= top && lx.vmas.all().iter().all(|v| v.end <= hint || v.start >= hint + len);
        if hint != 0 && free() { hint } else { lx.vmas.free_range(len).ok_or(-ENOMEM)? }
    };
    // Only now: what `unmap` frees is what no area names yet.
    if let Some((path, ro, must)) = to_share {
        match super::shared::map(&path) {
            Ok((id, gen)) => shared = Some((id, gen, ro)),
            Err(e) if must => return Err(e),
            Err(_) => {}
        }
    }
    let kind = match (shared, private_mem, file) {
        (Some((mem, gen, ro)), _, _) => Kind::Shared { mem, gen, base: at.wrapping_sub(off), ro },
        // Shared with the children to come: a memfd without a name.
        // shortcut: when few memfds are left (or for more than SIZE_MAX)
        // children get a copy; raise memfd::MAX if one needs it.
        (None, None, None) if fl & MAP_SHARED != 0 => match super::memfd::new_unnamed(len) {
            Ok((mem, gen)) => Kind::Shared { mem, gen, base: at, ro: false },
            Err(_) => Kind::Kept,
        },
        // Copied a page at a time, when written.
        (None, Some((mem, gen)), _) => Kind::Private { mem, gen, base: at.wrapping_sub(off) },
        (None, None, Some(path)) => Kind::File { file: super::mapped::id(&path).ok_or(-ENOMEM)?, base: at.wrapping_sub(off) },
        (None, None, None) => Kind::Anon,
    };
    lx.vmas.add(at, len, prot, kind).map_err(vma_err)?;
    Ok(at as i64)
}

pub fn munmap(lx: &mut Lx, root: u64, addr: u64, len: u64) -> Result<i64, i64> {
    let len = page_up(len).ok_or(-EINVAL)?;
    if addr % PAGE != 0 || len == 0 || !in_user(addr, len) {
        return Err(-EINVAL);
    }
    // Here, where others can have their turns, not when nobody maps it. (A
    // disk that refuses is tried again then.)
    let _ = super::shared::settle(lx, addr, addr + len);
    unmap(lx, root, addr, len)?;
    Ok(0)
}

/// `mremap`: smaller or larger in place, or (MREMAP_MAYMOVE) somewhere
/// else, with its pages. A range that is not all mapped is EFAULT (programs
/// probe their stack this way).
pub fn mremap(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    const MAYMOVE: u64 = 1;
    const FIXED: u64 = 2;
    let (old, flags) = (a[0], a[3]);
    let old_len = page_up(a[1]).ok_or(-EINVAL)?;
    let new_len = page_up(a[2]).ok_or(-EINVAL)?;
    if old % PAGE != 0 || flags & !(MAYMOVE | FIXED) != 0 || (flags & FIXED != 0 && flags & MAYMOVE == 0) || new_len == 0 || old_len == 0 {
        return Err(-EINVAL);
    }
    if !in_user(old, old_len) || !in_areas(lx, old, old_len) {
        return Err(-EFAULT);
    }
    let fixed = (flags & FIXED != 0).then_some(a[4]);
    if let Some(to) = fixed {
        if to % PAGE != 0 || !in_user(to, new_len) || (to < old + old_len && old < to + new_len) {
            return Err(-EINVAL);
        }
    }
    if new_len < old_len {
        unmap(lx, root, old + new_len, old_len - new_len)?;
    }
    let len = old_len.min(new_len);
    if fixed.is_none() && new_len <= old_len {
        return Ok(old as i64);
    }
    // What grows or moves is one area.
    let v = lx.vmas.find(old).filter(|v| old + len <= v.end).ok_or(-EFAULT)?;
    if v.kind == Kind::Image || !may_grow(lx, new_len - len, v.prot & PROT_WRITE != 0 && v.kind.shared_page(old).is_none(), (0, 0)) {
        return Err(-ENOMEM);
    }
    if fixed.is_none() && old + len == v.end && in_user(old, new_len) && !lx.vmas.all().iter().any(|o| o.start < old + new_len && v.end < o.end) {
        lx.vmas.add(v.end, new_len - len, v.prot, v.kind).map_err(vma_err)?;
        return Ok(old as i64);
    }
    if flags & MAYMOVE == 0 {
        return Err(-ENOMEM);
    }
    let to = match fixed {
        Some(to) => {
            unmap(lx, root, to, new_len)?;
            to
        }
        None => lx.vmas.free_range(new_len).ok_or(-ENOMEM)?,
    };
    lx.vmas.add(to, new_len, v.prot, v.kind.moved(to.wrapping_sub(old))).map_err(vma_err)?;
    let moved = move_pages(lx, root, old, to, len);
    // Those left behind go with their area (none, if all moved).
    let gone = lx.vmas.remove(old, len, |_, _| {}).map_err(vma_err);
    if moved.is_err() || gone.is_err() {
        sched::end_process(Outcome::OutOfMemory);
    }
    Ok(to as i64)
}

/// The pages of `[from, from + len)` are at `to` now.
fn move_pages(lx: &mut Lx, root: u64, from: u64, to: u64, len: u64) -> Result<(), ()> {
    let mut t = PageTables::from_root(root);
    let mut at = from;
    while let Some(page) = t.next_mapped(&mut Identity, at, from + len) {
        let fa = process::frames();
        let f = t.entry_flags(&mut Identity, page)[3] & (USER | WRITABLE | BORROWED | NO_EXEC);
        let frame = page_down(t.translate(&mut Identity, page).ok_or(())?);
        let before = fa.free_count();
        t.map(&mut Identity, fa, page - from + to, frame, f).map_err(|_| ())?;
        t.unmap_entry(&mut Identity, page);
        let taken = before.saturating_sub(fa.free_count());
        let pruned = t.prune(&mut Identity, fa, page);
        lx.pages = (lx.pages + taken).saturating_sub(pruned);
        if pruned > 0 {
            // The next page may take the frame of that table.
            cpus::flush(root);
        }
        at = page + PAGE;
    }
    cpus::flush(root);
    Ok(())
}

/// `mincore(addr, len, vec)`: one byte per page, 1 if it is in memory
/// now (0: it appears when touched). Every page must be in an area.
pub fn mincore(lx: &mut Lx, root: u64, addr: u64, len: u64, vec: u64) -> Result<i64, i64> {
    let len = page_up(len).ok_or(-ENOMEM)?;
    if addr % PAGE != 0 {
        return Err(-EINVAL);
    }
    if !in_user(addr, len.max(PAGE)) || (len > 0 && !in_areas(lx, addr, len)) {
        return Err(-ENOMEM);
    }
    // A part at a time, the others going on between: it may be a TiB.
    const PART: u64 = 4096;
    for first in (0..len / PAGE).step_by(PART as usize) {
        let (at, n) = (addr + first * PAGE, PART.min(len / PAGE - first));
        if first > 0 {
            sched::yield_now();
            if !in_areas(lx, at, n * PAGE) {
                return Err(-ENOMEM);
            }
        }
        let out = user(lx, root, vec + first, n, true).ok_or(-jinxed::linux::abi::EFAULT)?;
        for (k, b) in out.iter_mut().enumerate() {
            *b = mapped(root, at + k as u64 * PAGE) as u8;
        }
    }
    Ok(0)
}

/// `madvise`. `MADV_DONTNEED` and `MADV_FREE` let the pages of private
/// anonymous memory go: the next touch finds zeros, as Linux (allocators
/// such as mozjemalloc count on them), or the file's bytes again for a
/// mapped file (`MADV_DONTNEED`). Pages that must keep their bytes stay
/// (images, memfds, copies, shared memory). `MADV_POPULATE_*` touches them
/// all now; other advice changes nothing here.
pub fn madvise(lx: &mut Lx, root: u64, addr: u64, len: u64, advice: u64) -> Result<i64, i64> {
    const DONTNEED: u64 = 4;
    const FREE: u64 = 8;
    const POPULATE_READ: u64 = 22;
    const POPULATE_WRITE: u64 = 23;
    let len = page_up(len).ok_or(-EINVAL)?;
    // Not MADV_REMOVE, nor MADV_WIPEONFORK (18), which jinxed would not do.
    if addr % PAGE != 0 || !in_user(addr, len.max(PAGE)) || !matches!(advice, 0..=4 | FREE | 10..=17 | 19..=25) {
        return Err(-EINVAL);
    }
    if len == 0 {
        return Ok(0);
    }
    if !in_areas(lx, addr, len) {
        return Err(-ENOMEM);
    }
    if advice == DONTNEED || advice == FREE {
        let end = addr + len;
        let mut at = addr;
        while at < end {
            let Some(v) = lx.vmas.find(at) else { break };
            let to = v.end.min(end);
            if matches!(v.kind, Kind::Anon | Kind::Brk | Kind::Stack) || (advice == DONTNEED && matches!(v.kind, Kind::File { .. })) {
                free_pages(lx, root, at, to - at);
            }
            at = to;
        }
    }
    if advice == POPULATE_READ || advice == POPULATE_WRITE {
        populate(lx, root, addr, len, advice == POPULATE_WRITE)?;
    }
    Ok(0)
}

/// Touches the pages of `addr..addr+len`; others get a turn after each MiB.
fn populate(lx: &mut Lx, root: u64, addr: u64, len: u64, write: bool) -> Result<(), i64> {
    for (k, page) in (addr..addr + len).step_by(PAGE as usize).enumerate() {
        if k % 256 == 255 {
            sched::yield_now();
        }
        let v = lx.vmas.find(page).ok_or(-ENOMEM)?;
        if !jinxed::linux::elf::may_touch(v.prot, write) {
            return Err(-EINVAL);
        }
        let done = if !mapped(root, page) {
            fill(lx, root, page, v, write)
        } else if write {
            copy_on_write(lx, root, page, v).map(|_| ())
        } else {
            Ok(())
        };
        done.map_err(|m| if m == Missing::Memory { -ENOMEM } else { -EFAULT })?;
    }
    Ok(())
}

/// `mlock` and `mlock2` (`now`: with its pages there), `munlock`: nothing is
/// ever put on disk to make room, so everything is locked.
pub fn mlock(lx: &mut Lx, root: u64, addr: u64, len: u64, now: bool) -> Result<i64, i64> {
    let start = page_down(addr);
    let end = addr.checked_add(len).and_then(page_up).ok_or(-EINVAL)?;
    if start < end && !in_areas(lx, start, end - start) {
        return Err(-ENOMEM);
    }
    if now && populate(lx, root, start, end - start, false).is_err() {
        return Err(-ENOMEM);
    }
    Ok(0)
}

/// Is every page of `addr..addr+len` in some area (whatever it allows)?
pub fn in_areas(lx: &Lx, addr: u64, len: u64) -> bool {
    let mut at = addr;
    while at < addr + len {
        match lx.vmas.find(at) {
            Some(v) => at = v.end,
            None => return false,
        }
    }
    true
}

pub fn mprotect(lx: &mut Lx, root: u64, addr: u64, len: u64, prot: u64) -> Result<i64, i64> {
    // From there down to where the stack starts: how glibc makes it one that
    // is run, for a library that says it needs it.
    const GROWSDOWN: u64 = 0x100_0000;
    let mut len = page_up(len).ok_or(-ENOMEM)?;
    if addr % PAGE != 0 || prot & !(7 | GROWSDOWN) != 0 {
        return Err(-EINVAL);
    }
    let mut addr = addr;
    if prot & GROWSDOWN != 0 {
        let v = lx.vmas.find(addr).filter(|v| v.kind == Kind::Stack).ok_or(-EINVAL)?;
        (addr, len) = (v.start, len.saturating_add(addr - v.start));
    }
    if len == 0 {
        return Ok(0);
    }
    let prot = with_exec(lx, (prot & 7) as u8);
    // A memfd sealed against writes stays read-only, in every mapping.
    if prot & PROT_WRITE != 0 {
        let end = addr.saturating_add(len);
        let sealed = lx.vmas.all().iter().any(|v| {
            v.start < end && addr < v.end && matches!(v.kind, Kind::Shared { mem, gen, ro, .. } if ro || super::memfd::no_writes(super::memfd::seals(mem, gen)))
        });
        if sealed {
            return Err(-EACCES);
        }
    }
    lx.vmas.protect(addr, len, prot).map_err(vma_err)?;
    let t = PageTables::from_root(root);
    let (mut at, mut area) = (addr, None);
    while let Some(page) = t.next_mapped(&mut Identity, at, addr + len) {
        if area.is_none_or(|v: Vma| page >= v.end) {
            area = lx.vmas.find(page);
        }
        // A private area's page that still shows the memfd, or one shared
        // by a fork, stays read-only: writing it makes the copy. So does a
        // file's: writing it is told.
        let shown = if t.entry_flags(&mut Identity, page)[3] & BORROWED != 0 {
            area.is_some_and(|v| v.kind.private_page(page).is_some() || v.kind.shared_page(page).is_some_and(|p| super::memfd::tracked(p.0, p.1)))
        } else {
            t.translate(&mut Identity, page).is_some_and(|f| process::frames().is_shared(f))
        };
        set_flags(root, page, if shown { flags(prot) & !WRITABLE } else { flags(prot) });
        at = page + PAGE;
    }
    if len == PAGE { cpus::flush_page(root, addr) } else { cpus::flush(root) }
    Ok(0)
}

/// Does some program map memfd `id` writable?
pub fn mapped_writable(id: u8, gen: u16) -> bool {
    super::all().any(|lx| {
        lx.vmas.all().iter().any(|v| v.prot & PROT_WRITE != 0 && matches!(v.kind, Kind::Shared { mem, gen: g, .. } if mem == id && g == gen))
    })
}

/// The program `from` had a copy of the memory of `to`: the pages of its own
/// that it wrote are copied back, where that one still has them.
pub fn written(from: &Lx, from_root: u64, to: &mut Lx, to_root: u64) {
    let (f, t) = (PageTables::from_root(from_root), PageTables::from_root(to_root));
    for v in from.vmas.all() {
        let mut at = v.start;
        while let Some(page) = f.next_mapped(&mut Identity, at, v.end) {
            at = page + PAGE;
            let frame = f.translate(&mut Identity, page);
            if v.prot & PROT_WRITE == 0 || v.kind.shared_page(page).is_some() || frame == t.translate(&mut Identity, page) {
                continue;
            }
            if let Some(frame) = frame {
                other(to, to_root, page, frame_bytes(page_down(frame)), true, false);
            }
        }
    }
}

/// Puts the page at `page` of one space in another (`fork`): a page of the
/// program's own is shared until one of them writes it, and only read by
/// both till then (the caller makes all CPUs forget how it was).
pub fn copy_page(to: &mut Lx, from_root: u64, to_root: u64, page: u64, prot: u8) -> Result<(), ()> {
    let fa = process::frames();
    if fa.free_count() < RESERVE + 4 {
        return Err(());
    }
    let mut t = PageTables::from_root(from_root);
    let mut to_t = PageTables::from_root(to_root);
    let e = t.entry_flags(&mut Identity, page)[3];
    let mut before = fa.free_count();
    if e & BORROWED != 0 {
        let frame = page_down(t.translate(&mut Identity, page).ok_or(())?);
        // Writable only if it was (a private area's memfd page is not).
        let f = flags(prot) & (e | !WRITABLE);
        to_t.map(&mut Identity, fa, page, frame, f | BORROWED).map_err(|_| ())?;
        to.shown += 1;
    } else {
        if !t.share_page(&mut to_t, &mut Identity, fa, page, flags(prot)).map_err(|_| ())? {
            // Its holders can't be counted: a copy.
            let old = page_down(t.translate(&mut Identity, page).ok_or(())?);
            let new = fa.alloc_user().ok_or(())?;
            frame_bytes(new).copy_from_slice(frame_bytes(old));
            before = fa.free_count();
            if to_t.map(&mut Identity, fa, page, new, flags(prot)).is_err() {
                fa.free(new);
                return Err(());
            }
        }
        to.pages += 1;
    }
    to.pages += before.saturating_sub(fa.free_count());
    Ok(())
}
