//! Files mapped shared by programs that may write them (`mmap` with
//! MAP_SHARED of a file open to be written): their pages are a memfd's,
//! filled from the file when first touched. `read` and `write` see and
//! change them too, and they go to the file with `msync`, `fsync` and when
//! nobody maps it any more.

use core::ptr::addr_of_mut;

use jinxed::fs::Path;
use jinxed::linux::abi::{EINVAL, EIO, ENOMEM};
use jinxed::linux::opens::is_gone;
use jinxed::linux::vma::Kind;
use jinxed::linux::{page_up, PAGE};

use super::io::Seen;
use super::{files, memfd, opens, Lx};
use crate::process;

const MAX: usize = 64;

#[derive(Clone, Copy)]
struct Shared {
    path: Path,
    id: u8,
    gen: u16,
}

static mut ALL: [Option<Shared>; MAX] = [None; MAX];

fn all() -> &'static mut [Option<Shared>; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

pub fn paths() -> impl Iterator<Item = &'static mut Path> {
    all().iter_mut().flatten().map(|s| &mut s.path)
}

/// The memfd of the file at `path`, if it is mapped so.
pub fn of(path: &Path) -> Option<(u8, u16)> {
    all().iter().flatten().find(|s| s.path == *path).map(|s| (s.id, s.gen))
}

/// The same, made now if it is not.
pub fn map(path: &Path) -> Result<(u8, u16), i64> {
    if let Some(m) = of(path) {
        return Ok(m);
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
    all()[free] = Some(Shared { path: *path, id, gen });
    Ok((id, gen))
}

/// Fills `page`, new and all zeros, with page `n` of the file memfd `id`
/// shows (nothing to do for any other memfd). False: it can't be read.
pub fn load(id: u8, gen: u16, n: u64, page: &mut [u8]) -> bool {
    let Some(s) = all().iter().flatten().find(|s| (s.id, s.gen) == (id, gen)) else { return true };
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
pub fn read(path: &Path, at: u64, buf: &mut [u8]) {
    if let Some((id, gen)) = of(path) {
        present(id, gen, at, buf, false);
    }
}

/// `data` was written at `at` in the file at `path`.
pub fn wrote(path: &Path, at: u64, data: &[u8]) {
    let Some((id, gen)) = of(path) else { return };
    resized(path);
    // Through a stack buffer: `data` may be in one of those very pages.
    let mut piece = [0u8; 512];
    for (k, part) in data.chunks(512).enumerate() {
        piece[..part.len()].copy_from_slice(part);
        present(id, gen, at + k as u64 * 512, &mut piece[..part.len()], true);
    }
}

/// The file at `path` may have another size now.
pub fn resized(path: &Path) {
    if let (Some((id, gen)), Ok(i)) = (of(path), process::files().info(path.as_str())) {
        // One past what a memfd holds: the pages after that can't be had.
        let _ = memfd::resize(id, gen, (i.size as u64).min(memfd::SIZE_MAX));
    }
}

/// Writes the pages of memfd `id` that are not as the file has them.
/// shortcut: every page in memory is compared with the disk; note which
/// were written (the page tables' dirty bits) if large files are synced so.
fn flush(s: &Shared) -> Result<(), i64> {
    let size = process::files().info(s.path.as_str()).map_err(files::errno)?.size as u64;
    let (mut mine, mut disk) = ([0u8; PAGE as usize], [0u8; PAGE as usize]);
    for n in 0..size.div_ceil(PAGE) {
        if memfd::frame(s.id, s.gen, n, false).is_none() {
            continue;
        }
        let len = (size - n * PAGE).min(PAGE) as usize;
        let at = (n * PAGE) as u32;
        memfd::copy(s.id, s.gen, n * PAGE, &mut mine[..len], false);
        let got = process::files().read(s.path.as_str(), at, &mut disk[..len]).ok_or(-EIO)?;
        if got != len || mine[..len] != disk[..len] {
            process::files().put(s.path.as_str(), at, &mine[..len]).map_err(files::errno)?;
        }
    }
    Ok(())
}

/// The file at `path` gets what programs wrote in its pages; `None`: every
/// file does.
pub fn write_back(path: Option<&Path>) -> Result<(), i64> {
    for s in all().iter().flatten().filter(|s| path.is_none_or(|p| s.path == *p)) {
        flush(s)?;
    }
    Ok(())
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
    if end > addr && !super::mem::in_areas(lx, addr, end - addr) {
        return Err(-ENOMEM);
    }
    let mut some = false;
    for v in lx.vmas.all().iter().filter(|v| v.start < end && addr < v.end) {
        if let Kind::Shared { mem, gen, .. } = v.kind {
            if let Some(s) = all().iter().flatten().find(|s| (s.id, s.gen) == (mem, gen)) {
                flush(s)?;
                some = true;
            }
        }
    }
    if some && flags & SYNC != 0 {
        process::files().sync().map_err(files::errno)?;
    }
    Ok(0)
}

/// Forgets the files nobody maps any more, once they have what was
/// written. (Before `memfd::sweep`, which frees their pages.)
pub fn sweep(seen: &Seen) {
    for e in all().iter_mut() {
        let Some(s) = *e else { continue };
        if seen.mem(s.id as usize) {
            continue;
        }
        // A deleted one goes too, unless someone has it open.
        if !is_gone(s.path.as_str()) || opens::is_open(&s.path) {
            let _ = flush(&s);
        }
        *e = None;
        opens::dropped(&s.path);
    }
}
