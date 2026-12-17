//! The files Linux programs map (`mmap` of a file): their pages are read
//! when first touched, so a 160 MiB library costs only what is used. An
//! area names its file by an index here; an entry is taken back once no
//! area names it.

use core::ptr::addr_of_mut;

use kiro::fs::Path;
use kiro::linux::vma::Kind;

const MAX: usize = 512;

static mut FILES: [Option<Path>; MAX] = [None; MAX];

fn files() -> &'static mut [Option<Path>; MAX] {
    // SAFETY: kiro runs one task at a time, interrupts off in the kernel.
    unsafe { &mut *addr_of_mut!(FILES) }
}

/// The index for `path` (the one it has, or a new one).
pub fn id(path: &Path) -> Option<u16> {
    if let Some(i) = files().iter().position(|p| p.as_ref() == Some(path)) {
        return Some(i as u16);
    }
    if files().iter().all(Option::is_some) {
        sweep();
    }
    let i = files().iter().position(Option::is_none)?;
    files()[i] = Some(*path);
    Some(i as u16)
}

/// The file of index `id`.
pub fn path(id: u16) -> Option<Path> {
    files().get(id as usize).copied().flatten()
}

/// Frees the entries no area of any program names.
fn sweep() {
    let mut named = [false; MAX];
    for lx in super::all() {
        for v in lx.vmas.all() {
            if let Kind::File { file, .. } = v.kind {
                if let Some(n) = named.get_mut(file as usize) {
                    *n = true;
                }
            }
        }
    }
    for (f, named) in files().iter_mut().zip(named) {
        if !named {
            *f = None;
        }
    }
}
