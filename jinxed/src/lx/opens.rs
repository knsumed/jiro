//! The files and folders Linux programs have open (`jinxed::linux::opens`),
//! and what happens to those deleted or renamed meanwhile.

use jinxed::fs::{self, Path};
use jinxed::linux::abi::{ENFILE, O_ACCMODE, O_RDONLY};
use jinxed::linux::fds::Fd;
use jinxed::linux::notify::Did;
pub use jinxed::linux::opens::Open;
use jinxed::linux::opens::{is_gone, moved, Opens, Set, GONE};
use jinxed::linux::vma::{Kind, Vma};
use jinxed::linux::PAGE;

use super::{mapped, shared};
use crate::process;

/// The table, in frames taken when the first file is opened.
static mut TABLE: *mut Opens = core::ptr::null_mut();

fn table() -> Option<&'static mut Opens> {
    // SAFETY: jinxed runs one task at a time; the frames are the table's for
    // good, and zeros are an empty table.
    unsafe {
        if TABLE.is_null() {
            let pages = (size_of::<Opens>() as u64).div_ceil(PAGE);
            let at = process::frames().alloc_contiguous(pages)? as *mut Opens;
            core::ptr::write_bytes(at, 0, 1);
            TABLE = at;
        }
        TABLE.as_mut()
    }
}

/// A new entry for `path`; a descriptor must name it before the next
/// `collect`.
pub fn new(path: &Path, flags: u32) -> Result<u16, i64> {
    let t = table().ok_or(-ENFILE)?;
    if let Some(i) = t.add(path, flags) {
        return Ok(i);
    }
    super::io::collect();
    t.add(path, flags).ok_or(-ENFILE)
}

/// Entry `i`, as a descriptor names it.
pub fn get(i: u16) -> &'static mut Open {
    table().expect("a file open without a table").get(i)
}

/// How many files and folders are open.
pub fn count() -> usize {
    table().map_or(0, |t| t.used().count())
}

/// Does a program have the file at `path` open or mapped (as far as the
/// last `collect` knows)?
fn held(path: &Path) -> bool {
    is_open(path) || mapped::paths().chain(shared::paths()).any(|p| *p == *path)
}

pub fn is_open(path: &Path) -> bool {
    table().is_some_and(|t| t.used().any(|o| o.path == *path))
}

/// Is a program in the middle of reading the folder `dir` (`getdents`)?
pub fn reads(dir: &str) -> bool {
    table().is_some_and(|t| t.used().any(|o| o.pos > 2 && o.path.as_str() == dir))
}

/// Name number `at` (`files::place`) of the folder that holds `path` went,
/// or (`new`) came: those who read it go on where they were.
pub fn shift(path: &str, at: Option<u64>, new: bool) {
    let (Some(at), Some(t)) = (at, table()) else { return };
    let dir = jfs::parent(path);
    for o in t.used().filter(|o| o.pos > at && o.path.as_str() == dir) {
        o.pos = if new { o.pos + 1 } else { o.pos - 1 };
    }
}

/// Gives `to` as the new name of `from` to those who hold it or, for a
/// folder, what is in it.
pub fn rename(from: &Path, to: &Path) {
    let opened = table().into_iter().flat_map(|t| t.used().map(|o| &mut o.path));
    for p in opened.chain(mapped::paths()).chain(shared::paths()) {
        if let Some(new) = moved(p, from, to) {
            *p = new;
        }
    }
}

/// What jsh calls.
pub static HOLDERS: fs::Holders = fs::Holders { park: |p| park(p).is_some(), renamed: rename, did: super::notify::did, changed: shared::changed };

/// The file at `path` is being deleted. If a program still has it open or
/// mapped, it only gets another name: this one. Where there is no place to
/// keep it (a USB stick, no Linux tree), and for a folder, None.
pub fn park(path: &Path) -> Option<Path> {
    static mut NUMBER: u32 = 0;
    // One kept already goes for good: `rm -r` of the folder they are kept in
    // would find it again and again.
    if is_gone(path.as_str()) || !held(path) || !fs::same_disk(path.as_str(), GONE) {
        return None;
    }
    if !matches!(process::files().info(path.as_str()), Ok(i) if i.kind != jfs::Kind::Folder) {
        return None;
    }
    // Some holders may have gone already.
    super::io::collect();
    if !held(path) {
        return None;
    }
    let mut name = [0u8; GONE.len() + 8];
    name[..GONE.len()].copy_from_slice(GONE.as_bytes());
    // SAFETY: jinxed runs one task at a time.
    let n = unsafe {
        NUMBER = NUMBER.wrapping_add(1);
        NUMBER
    };
    for (i, d) in name[GONE.len()..].iter_mut().enumerate() {
        *d = b"0123456789abcdef"[(n >> (28 - 4 * i) & 15) as usize];
    }
    let to = core::str::from_utf8(&name).ok().and_then(Path::from_str)?;
    process::files().rename(path.as_str(), to.as_str()).ok()?;
    rename(path, &to);
    Some(to)
}

/// A holder of `path` went: a deleted file goes with its last one.
pub fn dropped(path: &Path) {
    if is_gone(path.as_str()) && !held(path) {
        let _ = process::files().delete(path.as_str());
    }
}

/// Must closing `fd` look for what nobody holds any more? A deleted file
/// goes at once, so do the locks held by one, and one written is told to
/// those who watch it; the entry of any other waits for the next `collect`.
pub fn to_collect(fd: &Fd) -> bool {
    fd.collected()
        || matches!(fd, Fd::File { open } | Fd::Dir { open } if is_gone(get(*open).path.as_str()) || super::locks::held_by(*open) || (fs::someone_watches() && written(get(*open))))
}

fn written(o: &Open) -> bool {
    o.flags & O_ACCMODE != O_RDONLY
}

/// Is `v` an area of a deleted file?
pub fn is_gone_area(v: &Vma) -> bool {
    matches!(v.kind, Kind::File { file, .. } if mapped::path(file).is_some_and(|p| is_gone(p.as_str())))
}

/// Frees the entries no descriptor names.
pub fn sweep(seen: &Set) {
    while let Some((i, o)) = table().and_then(|t| t.free_unseen(seen)) {
        super::locks::freed(i);
        if written(&o) {
            fs::did(o.path.as_str(), Did::Closed);
        }
        dropped(&o.path);
    }
}
