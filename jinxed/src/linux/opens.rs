//! Linux's "open file descriptions": what a file or folder opened by a
//! program is, and where its reading and writing goes on. Descriptors hold
//! an index here, so the copies made by `dup`, `fork` or a socket share it.

use crate::fs::Path;

/// Files and folders all Linux programs may have open together.
pub const MAX: usize = 4096;
/// A set of indices.
pub type Set = [u64; MAX / 64];

/// A deleted file some program still has open or mapped is kept under this
/// name and a number until its last holder goes (no program may name one).
pub const GONE: &str = "/arcane/linux/tmp/.gone-";

pub fn is_gone(path: &str) -> bool {
    path.starts_with(GONE)
}

#[derive(Clone, Copy)]
pub struct Open {
    pub path: Path,
    /// A file's offset; for a folder, how many names `getdents64` gave.
    pub pos: u64,
    /// The Linux open flags (`O_WRONLY`, `O_APPEND`...).
    pub flags: u32,
    /// No other open has this number: its index is used again.
    pub gen: u32,
}

/// All-zeros is an empty table.
pub struct Opens {
    used: Set,
    last: u32,
    all: [Open; MAX],
}

impl Opens {
    pub fn add(&mut self, path: &Path, flags: u32) -> Option<u16> {
        let w = self.used.iter().position(|w| *w != !0)?;
        let i = w * 64 + self.used[w].trailing_ones() as usize;
        self.used[w] |= 1 << (i % 64);
        self.last = self.last.wrapping_add(1);
        self.all[i] = Open { path: *path, pos: 0, flags, gen: self.last };
        Some(i as u16)
    }

    pub fn get(&mut self, i: u16) -> &mut Open {
        &mut self.all[i as usize]
    }

    pub fn used(&mut self) -> impl Iterator<Item = &mut Open> {
        self.all.iter_mut().zip(0..).filter(|(_, i)| self.used[i / 64] >> (i % 64) & 1 != 0).map(|(o, _)| o)
    }

    /// Frees one entry that no descriptor names (it is not in `seen`), and
    /// gives its index and what it was; `None` when there is none left.
    pub fn free_unseen(&mut self, seen: &Set) -> Option<(u16, Open)> {
        let w = (0..seen.len()).find(|&w| self.used[w] & !seen[w] != 0)?;
        let bit = (self.used[w] & !seen[w]).trailing_zeros() as usize;
        self.used[w] &= !(1 << bit);
        Some(((w * 64 + bit) as u16, self.all[w * 64 + bit]))
    }
}

/// `path` after `from` got the name `to`: itself, or what was in it.
/// `None` if it was elsewhere (or is too long now).
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<Path> {
    let rest = crate::fs::is_within(path.as_str(), from.as_str()).then(|| &path.as_str()[from.as_str().len()..])?;
    let mut buf = [0u8; crate::fs::MAX_PATH];
    let to = to.as_str().as_bytes();
    let end = to.len() + rest.len();
    buf.get_mut(..to.len())?.copy_from_slice(to);
    buf.get_mut(to.len()..end)?.copy_from_slice(rest.as_bytes());
    Path::from_str(core::str::from_utf8(&buf[..end]).ok()?)
}
