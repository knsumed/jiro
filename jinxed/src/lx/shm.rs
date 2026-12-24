//! Shared memory with a name: `/dev/shm`, where C libraries put what
//! `shm_open` and `sem_open` make. A name is a memfd jinxed keeps until the
//! name is deleted; programs kept apart see their own names only.

use core::ptr::addr_of_mut;

use jinxed::linux::abi::*;
use jinxed::linux::fds::Fd;
use jinxed::linux::procfs::{self, Node, What};
use jinxed::linux::view::View;

use super::files::target_link;
use super::{memfd, Lx};
use crate::process::Space;

/// Names at once, and the longest one.
const MAX: usize = 64;
const NAME_MAX: usize = 64;
/// Most names of one view, and of all views: none takes all from the
/// others, nor from the programs that are not kept apart.
const OF_VIEW: usize = 16;
const OF_VIEWS: usize = 48;

#[derive(Clone, Copy)]
struct Name {
    text: [u8; NAME_MAX],
    /// 0: free.
    len: usize,
    /// Whose it is (`scope`).
    scope: usize,
    id: u8,
    gen: u16,
}

static mut NAMES: [Name; MAX] = [Name { text: [0; NAME_MAX], len: 0, scope: 0, id: 0, gen: 0 }; MAX];

fn names() -> &'static mut [Name; MAX] {
    // SAFETY: jinxed runs one task at a time.
    unsafe { &mut *addr_of_mut!(NAMES) }
}

fn scope(view: Option<&View>) -> usize {
    view.map_or(0, |v| v as *const View as usize)
}

impl Name {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }
}

fn find(view: Option<&View>, name: &str) -> Option<&'static mut Name> {
    names().iter_mut().find(|n| n.len > 0 && n.scope == scope(view) && n.as_str() == name)
}

/// The name of the shared memory `path` is, if it is in `/dev/shm`.
pub fn name_in(path: &str) -> Option<&str> {
    match procfs::find(path) {
        Some(Node { what: What::Shm, name, .. }) => Some(name),
        _ => None,
    }
}

/// The memfd with this name.
pub fn get(view: Option<&View>, name: &str) -> Option<(u8, u16)> {
    find(view, name).map(|n| (n.id, n.gen))
}

/// The names the program sees, with a number for each that stays its own.
pub fn list(view: Option<&View>) -> impl Iterator<Item = (usize, &'static str)> {
    let whose = scope(view);
    names().iter().enumerate().filter(move |(_, n)| n.len > 0 && n.scope == whose).map(|(i, n)| (i, n.as_str()))
}

/// The name of memfd `id`, if it has one.
pub fn name_of(id: u8, gen: u16) -> Option<&'static str> {
    names().iter().find(|n| n.len > 0 && (n.id, n.gen) == (id, gen)).map(|n| n.as_str())
}

fn add(view: Option<&View>, name: &str, id: u8, gen: u16) -> Result<(), i64> {
    if name.len() > NAME_MAX {
        return Err(-ENAMETOOLONG);
    }
    let scope = scope(view);
    let used = |of: fn(usize, usize) -> bool| names().iter().filter(|n| n.len > 0 && of(n.scope, scope)).count();
    if scope != 0 && (used(|a, b| a == b) >= OF_VIEW || used(|a, _| a != 0) >= OF_VIEWS) {
        return Err(-ENOSPC);
    }
    let n = names().iter_mut().find(|n| n.len == 0).ok_or(-ENOSPC)?;
    n.text[..name.len()].copy_from_slice(name.as_bytes());
    (n.len, n.scope, n.id, n.gen) = (name.len(), scope, id, gen);
    memfd::keep(id, gen);
    Ok(())
}

fn remove(n: &mut Name) {
    n.len = 0;
    memfd::drop(n.id, n.gen);
}

/// Opens (and makes, as `flags` say) the shared memory `name`.
pub fn open(lx: &Lx, name: &str, flags: u32) -> Result<Fd, i64> {
    let ro = flags & O_ACCMODE == O_RDONLY;
    let (id, gen) = match get(lx.view, name) {
        Some(_) if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL => return Err(-EEXIST),
        Some(_) if flags & O_DIRECTORY != 0 => return Err(-ENOTDIR),
        Some((id, gen)) => {
            if flags & O_TRUNC != 0 && !ro {
                memfd::resize(id, gen, 0)?;
            }
            (id, gen)
        }
        None if flags & O_CREAT == 0 => return Err(-ENOENT),
        None => {
            let (id, gen) = memfd::new_or_collect(0)?;
            // Nobody may close it to the others.
            let _ = memfd::add_seals(id, gen, memfd::SEAL_SEAL, false);
            if let Err(e) = add(lx.view, name, id, gen) {
                super::io::collect();
                return Err(e);
            }
            (id, gen)
        }
    };
    Ok(Fd::Mem { id, gen, pos: 0, ro })
}

/// `unlink`: the memory stays while a program holds it.
pub fn unlink(view: Option<&View>, name: &str) -> Result<i64, i64> {
    remove(find(view, name).ok_or(-ENOENT)?);
    super::io::collect();
    Ok(0)
}

/// `rename`, inside `/dev/shm`: what `to` named goes.
pub fn rename(view: Option<&View>, from: &str, to: &str, replace: bool) -> Result<i64, i64> {
    if to.len() > NAME_MAX {
        return Err(-ENAMETOOLONG);
    }
    let n = find(view, from).ok_or(-ENOENT)?;
    match get(view, to) {
        Some(_) if !replace => return Err(-EEXIST),
        // Two names of the same thing: both stay (POSIX).
        Some(m) if m == (n.id, n.gen) => return Ok(0),
        Some(_) => unlink(view, to).map(|_| ())?,
        None => {}
    }
    n.text[..to.len()].copy_from_slice(to.as_bytes());
    n.len = to.len();
    Ok(0)
}

/// `link`: a second name for shared memory, which is how `sem_open` makes a
/// semaphore appear all at once. jfs has no such names: for a file,
/// programs fall back (Firefox locks its profile with fcntl).
pub fn link(s: &Space, lx: &mut Lx, d1: i64, from: u64, d2: i64, to: u64) -> Result<i64, i64> {
    let (from, to) = (target_link(s, lx, d1, from)?, target_link(s, lx, d2, to)?);
    let (Target::Made(from), Target::Made(to)) = (from, to) else { return Err(-EPERM) };
    let (from, to) = (name_in(from.as_str()).ok_or(-EPERM)?, name_in(to.as_str()).ok_or(-EPERM)?);
    let (id, gen) = get(lx.view, from).ok_or(-ENOENT)?;
    if get(lx.view, to).is_some() {
        return Err(-EEXIST);
    }
    add(lx.view, to, id, gen).map(|_| 0)
}

/// The last program with this view ended: so do its names.
pub fn forget(view: &View) {
    for n in names().iter_mut().filter(|n| n.len > 0 && n.scope == scope(Some(view))) {
        remove(n);
    }
}
