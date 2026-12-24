//! Pipes with a name (`mkfifo`). jfs has no such thing: like a socket's,
//! the name lives here, until it is deleted or jinxed stops.

use core::ptr::addr_of_mut;

use jinxed::fs::Path;
use jinxed::linux::abi::{EEXIST, EMFILE, ENOSPC, ENXIO, O_ACCMODE, O_CLOEXEC, O_NONBLOCK, O_RDWR, O_WRONLY};
use jinxed::linux::fds::Fd;

use super::{files, io, pipe, Lx};
use crate::process;

const MAX: usize = 32;
/// Most of them where a program kept apart may make some.
const APART_MAX: usize = 8;

#[derive(Clone, Copy)]
struct Fifo {
    path: Path,
    /// Its pipe, while some end of it is open (`gen` 0: none is).
    id: u8,
    gen: u16,
}

static mut ALL: [Option<Fifo>; MAX] = [None; MAX];

fn all() -> &'static mut [Option<Fifo>; MAX] {
    // SAFETY: jinxed runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(ALL) }
}

fn find(path: &str) -> Option<&'static mut Option<Fifo>> {
    all().iter_mut().find(|f| f.is_some_and(|f| f.path.as_str() == path))
}

/// Is there one at `path`? (Not once the folder it was in is gone.)
pub fn named(path: &str) -> bool {
    let Some(f) = find(path) else { return false };
    let there = process::files().info(jfs::parent(path)).is_ok_and(|i| i.kind == jfs::Kind::Folder);
    if !there {
        *f = None;
    }
    there
}

/// The names of those in `folder`.
pub fn list(folder: &str, mut f: impl FnMut(&str)) {
    for p in all().iter().flatten().map(|f| &f.path).filter(|p| jfs::parent(p.as_str()) == folder) {
        f(&p.as_str()[p.as_str().rfind('/').map_or(0, |k| k + 1)..]);
    }
}

pub fn make(lx: &Lx, path: &Path) -> Result<(), i64> {
    process::files().info(jfs::parent(path.as_str())).map_err(files::errno)?;
    // Those whose folder is gone give their place.
    for p in all().iter().flatten().map(|f| f.path) {
        named(p.as_str());
    }
    if find(path.as_str()).is_some() {
        return Err(-EEXIST);
    }
    if lx.view.is_some_and(|v| all().iter().flatten().filter(|f| v.open(f.path.as_str())).count() >= APART_MAX) {
        return Err(-ENOSPC);
    }
    *all().iter_mut().find(|f| f.is_none()).ok_or(-ENOSPC)? = Some(Fifo { path: *path, id: 0, gen: 0 });
    Ok(())
}

/// The name of the one whose pipe this is.
pub fn path_of(id: u8, gen: u16) -> Option<Path> {
    all().iter().flatten().find(|f| f.gen != 0 && (f.id, f.gen) == (id, gen)).map(|f| f.path)
}

/// This pipe is no more: its numbers may be another's one day.
pub fn freed(id: u8, gen: u16) {
    for f in all().iter_mut().flatten().filter(|f| (f.id, f.gen) == (id, gen)) {
        f.gen = 0;
    }
}

/// `unlink`: those who have it open keep it. False: there is none.
pub fn unname(path: &str) -> bool {
    find(path).is_some_and(|f| f.take().is_some())
}

/// `from` is `to` now. False: there is none.
pub fn rename(from: &str, to: &Path) -> bool {
    match find(from) {
        Some(Some(f)) => {
            f.path = *to;
            true
        }
        _ => false,
    }
}

/// Opens an end of the one at `path`, which is there: waits for the other
/// end, but not with O_NONBLOCK, or if it opens both (`exec 3<>fifo`).
pub fn open(lx: &mut Lx, path: &str, flags: u32) -> Result<i64, i64> {
    let (write, both) = (flags & O_ACCMODE == O_WRONLY, flags & O_ACCMODE == O_RDWR);
    let Some(Some(f)) = find(path) else { return Err(-ENXIO) };
    let live = pipe::gen_of(f.id) == Some(f.gen);
    let nonblock = flags & O_NONBLOCK != 0;
    if write && nonblock && !(live && pipe::is_read(f.id)) {
        return Err(-ENXIO);
    }
    if !live {
        (f.id, f.gen) = pipe::new()?;
    }
    let (id, gen) = (f.id, f.gen);
    let end = if both { Fd::Fifo { id, gen, nonblock } } else { Fd::Pipe { id, gen, write, nonblock } };
    let Some(fd) = lx.fds.open(end, flags & O_CLOEXEC != 0) else {
        io::collect();
        return Err(-EMFILE);
    };
    let met = if both { pipe::meet(id, gen, true, true).and(pipe::meet(id, gen, false, true)) } else { pipe::meet(id, gen, write, nonblock) };
    if let Err(e) = met {
        files::let_go(lx, fd);
        io::collect();
        return Err(e);
    }
    Ok(fd)
}
