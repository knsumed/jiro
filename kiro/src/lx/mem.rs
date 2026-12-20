//! A Linux program's memory: pages that appear when first touched,
//! `brk`, `mmap`, `munmap`, `mprotect`, and checked access to it for the
//! system calls.

use kiro::linux::abi::{EACCES, EBADF, EEXIST, EINVAL, ENODEV, ENOMEM, EPERM};
use kiro::linux::elf::{PROT_EXEC, PROT_READ, PROT_WRITE};
use kiro::linux::fds::Fd;
use kiro::linux::vma::{Kind, Vma, VmaError};
use kiro::linux::{page_down, page_up, BRK_MAX, MAX_PAGES, MMAP_END, PAGE, USER_LOW};
use kiro::memory::paging::{PageTables, BORROWED, USER, WRITABLE};
use kiro::tasks::Outcome;

use super::Lx;
use crate::process::{self, Identity};
use crate::{arch, sched};

/// Free frames kiro keeps for itself: a Linux program never takes them.
const RESERVE: u64 = 1024;

const MAP_SHARED: u64 = 0x01;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;

/// Page flags for Linux rights. Without NX, exec is read.
pub fn flags(prot: u8) -> u64 {
    if prot & (PROT_READ | PROT_WRITE | PROT_EXEC) == 0 {
        return 0; // kiro's only: any touch faults
    }
    USER | if prot & PROT_WRITE != 0 { WRITABLE } else { 0 }
}

pub fn mapped(root: u64, page: u64) -> bool {
    PageTables::from_root(root).translate(&mut Identity, page).is_some()
}

pub fn set_flags(root: u64, page: u64, f: u64) {
    PageTables::from_root(root).set_flags(&mut Identity, page, f);
}

fn flush() {
    // SAFETY: reloading the same tables drops stale translations.
    unsafe { arch::load_cr3(arch::cr3()) };
}

/// Maps a zeroed page; `Err` when the program may not have more memory.
/// The tables the page needs count as its memory too. Returns its frame.
pub fn map_page(lx: &mut Lx, root: u64, page: u64, f: u64) -> Result<u64, ()> {
    // The page and at most three new tables.
    if super::group_pages(lx) + 4 > MAX_PAGES || process::frames().free_count() < RESERVE + 4 {
        return Err(());
    }
    let frame = process::user_frame().ok_or(())?;
    let fa = process::frames();
    let before = fa.free_count();
    if PageTables::from_root(root).map(&mut Identity, fa, page, frame, f).is_err() {
        fa.free(frame);
        return Err(());
    }
    lx.pages += 1 + before.saturating_sub(fa.free_count());
    Ok(frame)
}

/// Maps page `n` of a memfd (taken now if new) at `page`: the frame stays
/// the memfd's. Only the tables count as the program's memory. `Err` if
/// the memfd has no such page (past its end) or memory ran out.
fn map_borrowed(lx: &mut Lx, root: u64, page: u64, mem: u8, gen: u16, n: u64, f: u64) -> Result<(), Missing> {
    if super::group_pages(lx) + 3 > MAX_PAGES || process::frames().free_count() < RESERVE + 4 {
        return Err(Missing::Memory);
    }
    let frame = super::memfd::frame(mem, gen, n, true).ok_or(Missing::Page)?;
    let fa = process::frames();
    let before = fa.free_count();
    PageTables::from_root(root).map(&mut Identity, fa, page, frame, f | BORROWED).map_err(|_| Missing::Memory)?;
    lx.pages += before.saturating_sub(fa.free_count());
    Ok(())
}

/// Maps at `page` a page of the program's own holding page `n` of a memfd
/// as it is now (zeros past its end): a private mapping written to.
fn own_copy(lx: &mut Lx, root: u64, page: u64, mem: u8, gen: u16, n: u64, prot: u8) -> Result<(), Missing> {
    let frame = map_page(lx, root, page, flags(prot)).map_err(|_| Missing::Memory)?;
    // SAFETY: the frame was just taken for this page, identity-mapped.
    let dest = unsafe { core::slice::from_raw_parts_mut(process::frame_ptr(frame), PAGE as usize) };
    super::memfd::copy(mem, gen, n * PAGE, dest, false);
    Ok(())
}

/// The program writes page `page` of a private memfd area that shows the
/// memfd's own page: it gets its copy now (copy on write). False if
/// `page` is not such a page.
fn copy_on_write(lx: &mut Lx, root: u64, page: u64, v: Vma) -> Result<bool, Missing> {
    let Some((mem, gen, n)) = v.kind.private_page(page) else { return Ok(false) };
    if v.prot & PROT_WRITE == 0 || PageTables::from_root(root).entry_flags(&mut Identity, page)[3] & BORROWED == 0 {
        return Ok(false);
    }
    PageTables::from_root(root).unmap_entry(&mut Identity, page);
    own_copy(lx, root, page, mem, gen, n, v.prot)?;
    flush();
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
        return fill_from_file(lx, root, page, file, base, v.prot);
    }
    if let Some((mem, gen, n)) = v.kind.private_page(page) {
        // Read: the memfd's page, never writable. Written: a copy.
        if !write {
            return map_borrowed(lx, root, page, mem, gen, n, flags(v.prot) & !WRITABLE);
        }
        return own_copy(lx, root, page, mem, gen, n, v.prot);
    }
    match v.kind.shared_page(page) {
        Some((mem, gen, n)) => map_borrowed(lx, root, page, mem, gen, n, flags(v.prot)),
        None => map_page(lx, root, page, flags(v.prot)).map(|_| ()).map_err(|_| Missing::Memory),
    }
}

/// A page of a mapped file, read now (zeros past the file's end). `root`
/// is the running program's: the page is written through its address.
fn fill_from_file(lx: &mut Lx, root: u64, page: u64, file: u16, base: u64, prot: u8) -> Result<(), Missing> {
    map_page(lx, root, page, flags(PROT_READ | PROT_WRITE)).map_err(|_| Missing::Memory)?;
    if let (Some(path), Ok(from)) = (super::mapped::path(file), u32::try_from(page.wrapping_sub(base))) {
        if !kiro::fs::is_private(path.as_str()) {
            // SAFETY: just mapped, writable, in the running program's space.
            let dest = unsafe { core::slice::from_raw_parts_mut(page as *mut u8, PAGE as usize) };
            let read = process::files().read(path.as_str(), from, dest);
            // A stick taken out: no zeros in place of its code or data.
            if read.is_none() && kiro::fs::is_media(path.as_str()) {
                return Err(Missing::Page);
            }
        }
    }
    set_flags(root, page, flags(prot));
    flush();
    Ok(())
}

/// Unmaps and frees the pages of `[start, start + len)` that exist, and
/// the tables left empty. Only mapped pages cost time.
fn free_pages(lx: &mut Lx, root: u64, start: u64, len: u64) {
    let mut t = PageTables::from_root(root);
    let end = start.saturating_add(len);
    let mut at = start;
    while let Some(page) = t.next_mapped(&mut Identity, at, end) {
        if let Some(frame) = t.unmap(&mut Identity, page) {
            process::frames().free(frame);
            lx.pages = lx.pages.saturating_sub(1);
        }
        let tables = t.prune(&mut Identity, process::frames(), page);
        lx.pages = lx.pages.saturating_sub(tables);
        at = page + PAGE;
    }
}

/// A page fault in a Linux program: true if it touched memory it may use
/// for the first time (now mapped), false if it must end.
pub fn page_fault(addr: u64, error: u64) -> bool {
    let Some((s, lx)) = super::current() else { return false };
    let write = error & 2 != 0;
    let Some(v) = lx.vmas.find(addr) else { return false };
    if !kiro::linux::elf::may_touch(v.prot, write) {
        return false;
    }
    if error & 1 != 0 {
        // The page is there: a write to a private memfd page gets a copy;
        // anything else broke the page's rights.
        return match (write, copy_on_write(lx, s.root, page_down(addr), v)) {
            (true, Ok(done)) => done,
            (_, Err(Missing::Memory)) => sched::end_process(Outcome::OutOfMemory),
            _ => false,
        };
    }
    match fill(lx, s.root, page_down(addr), v, write) {
        Ok(()) => true,
        Err(Missing::Page) => false,
        Err(Missing::Memory) => sched::end_process(Outcome::OutOfMemory),
    }
}

/// The area behind `addr` in the running Linux program and, for a mapped
/// file, the file (for crash reports).
pub fn area_at(addr: u64) -> Option<(Vma, Option<kiro::fs::Path>)> {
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
    // SAFETY: user pages of the loaded tables, present (checked above).
    unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

/// `len` bytes of the program's memory at `addr`, if it may read them (or
/// write them). Missing pages are made now.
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
            // kiro writes for the program: a private memfd page is copied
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
    // SAFETY: inside the program's areas, mapped, in the loaded space.
    Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len as usize) })
}

/// A NUL-ended string of the program (without the NUL), at most `max`
/// bytes.
pub fn cstr(lx: &mut Lx, root: u64, addr: u64, max: u64) -> Result<&'static [u8], i64> {
    let efault = -kiro::linux::abi::EFAULT;
    let mut len = 0;
    loop {
        let at = addr.checked_add(len).ok_or(efault)?;
        let chunk = (page_down(at) + PAGE - at).min(max + 1 - len);
        let bytes = user(lx, root, at, chunk, false).ok_or(efault)?;
        if let Some(i) = bytes.iter().position(|c| *c == 0) {
            let all = user(lx, root, addr, len + i as u64, false).ok_or(efault)?;
            return Ok(all);
        }
        len += chunk;
        if len > max {
            return Err(-kiro::linux::abi::ENAMETOOLONG);
        }
    }
}

/// `brk`: the end of the heap after the image.
pub fn brk(lx: &mut Lx, root: u64, want: u64) -> u64 {
    // An i386 program's heap stops below its mmap window.
    let max = if lx.compat { kiro::linux::MMAP32_BASE } else { lx.brk_start + BRK_MAX };
    if want < lx.brk_start || want > max {
        return lx.brk;
    }
    let (old_end, new_end) = (page_up(lx.brk).unwrap_or(lx.brk), page_up(want).unwrap_or(want));
    if new_end > old_end {
        if lx.vmas.add(old_end, new_end - old_end, PROT_READ | PROT_WRITE, Kind::Brk).is_err() {
            return lx.brk;
        }
    } else if new_end < old_end {
        if lx.vmas.remove(new_end, old_end - new_end, |_, _| {}).is_err() {
            return lx.brk;
        }
        free_pages(lx, root, new_end, old_end - new_end);
        flush();
    }
    lx.brk = want;
    want
}

/// The end of the program's half: Linux's (47 bits, less a page).
const USER_TOP: u64 = 0x7FFF_FFFF_F000;

/// Is `[addr, addr + len)` somewhere a program may put memory?
fn in_user(addr: u64, len: u64) -> bool {
    addr >= USER_LOW && addr.checked_add(len).is_some_and(|e| e <= USER_TOP)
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
    flush();
    Ok(())
}

pub fn mmap(lx: &mut Lx, root: u64, a: [u64; 6]) -> Result<i64, i64> {
    let (addr, len, prot, fl, fd, off) = (a[0], a[1], (a[2] & 7) as u8, a[3], a[4] as i32 as i64, a[5]);
    if len == 0 || off % PAGE != 0 {
        return Err(-EINVAL);
    }
    let len = page_up(len).filter(|l| *l <= MMAP_END).ok_or(-ENOMEM)?;
    // What the pages hold: zeros, a file read now, or a memfd.
    let mut shared = None;
    let mut private_mem = None;
    let file = if fl & MAP_ANONYMOUS != 0 {
        None
    } else {
        match lx.fds.get(fd) {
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
            Some(Fd::File { path, flags, .. }) => {
                if fl & MAP_SHARED != 0 && prot & PROT_WRITE != 0 {
                    return Err(-ENODEV);
                }
                if *flags & kiro::linux::abi::O_ACCMODE == kiro::linux::abi::O_WRONLY {
                    return Err(-EACCES);
                }
                Some(*path)
            }
            Some(_) => return Err(-ENODEV),
            None => return Err(-EBADF),
        }
    };
    let at = if fl & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0 {
        if addr % PAGE != 0 || !in_user(addr, len) {
            return Err(-EINVAL);
        }
        if fl & MAP_FIXED_NOREPLACE != 0 && !lx.vmas.all().iter().all(|v| v.end <= addr || v.start >= addr + len) {
            return Err(-EEXIST);
        }
        unmap(lx, root, addr, len)?;
        addr
    } else {
        lx.vmas.free_range(len).ok_or(-ENOMEM)?
    };
    let kind = match (shared, private_mem, file) {
        (Some((mem, gen, ro)), _, _) => Kind::Shared { mem, gen, base: at.wrapping_sub(off), ro },
        // Copied a page at a time, when written.
        (None, Some((mem, gen)), _) => Kind::Private { mem, gen, base: at.wrapping_sub(off) },
        (None, None, Some(path)) => Kind::File { file: super::mapped::id(&path).ok_or(-ENOMEM)?, base: at.wrapping_sub(off) },
        (None, None, None) if fl & MAP_SHARED != 0 => Kind::Kept,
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
    unmap(lx, root, addr, len)?;
    Ok(0)
}

/// `mremap`: smaller in place; a range that is not all mapped is EFAULT
/// (programs probe their stack this way); growing is refused (ENOMEM),
/// and malloc then copies.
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
        return Err(-kiro::linux::abi::EFAULT);
    }
    if flags & FIXED != 0 || new_len > old_len {
        return Err(-ENOMEM);
    }
    if new_len < old_len {
        unmap(lx, root, old + new_len, old_len - new_len)?;
    }
    Ok(old as i64)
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
    let pages = len / PAGE;
    let out = user(lx, root, vec, pages, true).ok_or(-kiro::linux::abi::EFAULT)?;
    for (k, b) in out.iter_mut().enumerate() {
        *b = mapped(root, addr + k as u64 * PAGE) as u8;
    }
    Ok(0)
}

/// `madvise`. `MADV_DONTNEED` and `MADV_FREE` let the pages of private
/// anonymous memory go: the next touch finds zeros, as Linux (allocators
/// such as mozjemalloc count on them). Pages that must keep their bytes
/// stay (images, files, memfds, copies, shared memory). Other advice
/// changes nothing here.
pub fn madvise(lx: &mut Lx, root: u64, addr: u64, len: u64, advice: u64) -> Result<i64, i64> {
    const DONTNEED: u64 = 4;
    const FREE: u64 = 8;
    let len = page_up(len).ok_or(-EINVAL)?;
    if addr % PAGE != 0 || !in_user(addr, len.max(PAGE)) {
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
            if matches!(v.kind, Kind::Anon | Kind::Brk | Kind::Stack) {
                free_pages(lx, root, at, to - at);
            }
            at = to;
        }
        flush();
    }
    Ok(0)
}

/// Is every page of `addr..addr+len` in some area (whatever it allows)?
fn in_areas(lx: &Lx, addr: u64, len: u64) -> bool {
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
    let len = page_up(len).ok_or(-ENOMEM)?;
    if addr % PAGE != 0 || prot & !7 != 0 {
        return Err(-EINVAL);
    }
    if len == 0 {
        return Ok(0);
    }
    let prot = prot as u8;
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
    let mut at = addr;
    while let Some(page) = t.next_mapped(&mut Identity, at, addr + len) {
        // A private area's page that still shows the memfd stays
        // read-only: writing it makes the copy.
        let shown = t.entry_flags(&mut Identity, page)[3] & BORROWED != 0 && lx.vmas.find(page).is_some_and(|v| v.kind.private_page(page).is_some());
        set_flags(root, page, if shown { flags(prot) & !WRITABLE } else { flags(prot) });
        at = page + PAGE;
    }
    flush();
    Ok(0)
}

/// Does some program map memfd `id` writable?
pub fn mapped_writable(id: u8, gen: u16) -> bool {
    super::all().any(|lx| {
        lx.vmas.all().iter().any(|v| v.prot & PROT_WRITE != 0 && matches!(v.kind, Kind::Shared { mem, gen: g, .. } if mem == id && g == gen))
    })
}

/// Copies the page at `page` from one space to another (`fork`): a copy
/// of the program's own pages, the same frame for shared memory.
pub fn copy_page(to: &mut Lx, from_root: u64, to_root: u64, page: u64, prot: u8) -> Result<(), ()> {
    let t = PageTables::from_root(from_root);
    let e = t.entry_flags(&mut Identity, page)[3];
    if e & BORROWED != 0 {
        let frame = page_down(t.translate(&mut Identity, page).ok_or(())?);
        if super::group_pages(to) + 3 > MAX_PAGES {
            return Err(());
        }
        let fa = process::frames();
        let before = fa.free_count();
        // Writable only if it was (a private area's memfd page is not).
        let f = flags(prot) & (e | !WRITABLE);
        PageTables::from_root(to_root).map(&mut Identity, fa, page, frame, f | BORROWED).map_err(|_| ())?;
        to.pages += before.saturating_sub(fa.free_count());
        return Ok(());
    }
    let frame = map_page(to, to_root, page, flags(prot))?;
    // SAFETY: `page` is mapped in the loaded space; the frame is new.
    unsafe { core::ptr::copy_nonoverlapping(page as *const u8, process::frame_ptr(frame), PAGE as usize) };
    Ok(())
}
