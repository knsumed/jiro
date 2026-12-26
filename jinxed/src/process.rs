//! Programs' memory and their syscalls.
//!
//! Each program has its own address space. Its PML4 and PDPT are its own;
//! PDPT[0] is the kernel's (the identity map of the first GiB, pages only
//! jinxed can use). In the 1-2 GiB that follow, it has its image at `jx::BASE`,
//! its stack below `jx::STACK_TOP`, and a heap from `HEAP` that `alloc`
//! grows (bump only, freed all at once when the program ends).

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::Ordering::Relaxed;

use jinxed::fs::{self, Path};
use jinxed::jsh::{self, Program};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::paging::{PageTables, PhysMem, HUGE_PAGE, NO_EXEC, PRESENT, USER, WRITABLE};
use jinxed::memory::PAGE;
use jinxed::net::Error as NetError;
use jinxed::tasks::Outcome;
use jinxed::watch;

use crate::console;
use crate::{netdev, sound, ui};
use crate::hajime;
use crate::lx::{files as lx_files, opens, shared};
use crate::{arch, cputime, disk, sched};

pub const SYS_PRINT: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_PRINT_INT: u64 = 3;
pub const SYS_ALLOC: u64 = 4;
pub const SYS_FILE_SIZE: u64 = 5;
pub const SYS_READ_FILE: u64 = 6;
pub const SYS_WRITE_FILE: u64 = 7;
pub const SYS_ARGS: u64 = 8;
pub const SYS_YIELD: u64 = 9;
pub const SYS_SLEEP: u64 = 10;
pub const SYS_TIME: u64 = 11;
pub const SYS_SPAWN: u64 = 12;
pub const SYS_WAIT: u64 = 13;
pub const SYS_SOUND: u64 = 14;
pub const SYS_WINDOW: u64 = 15;
pub const SYS_DRAW: u64 = 16;
pub const SYS_EVENT: u64 = 17;
pub const SYS_CONNECT: u64 = 18;
pub const SYS_SEND: u64 = 19;
pub const SYS_RECEIVE: u64 = 20;
pub const SYS_CLOSE: u64 = 21;
pub const SYS_PING: u64 = 22;
pub const SYS_NET_STATUS: u64 = 23;
pub const SYS_CONNECT_TLS: u64 = 24;
pub const SYS_WINDOW_SIZE: u64 = 25;
pub const SYS_LIST: u64 = 26;
pub const SYS_CLIP_SET: u64 = 27;
pub const SYS_CLIP_GET: u64 = 28;
pub const SYS_MAKE_FOLDER: u64 = 29;
pub const SYS_DELETE: u64 = 30;
pub const SYS_RENAME: u64 = 31;
pub const SYS_READ_AT: u64 = 32;
pub const SYS_APPEND: u64 = 33;
pub const SYS_LAUNCH: u64 = 34;
pub const SYS_FULL_PATH: u64 = 35;
pub const SYS_RESIZE: u64 = 36;
pub const SYS_MAKE_LINK: u64 = 37;
pub const SYS_ALONE: u64 = 38;
pub const SYS_RUN_APART: u64 = 39;
pub const SYS_BUS_NEXT: u64 = 40;
pub const SYS_BUS_SEND: u64 = 41;
pub const SYS_SHOW: u64 = 42;
pub const SYS_ENDED: u64 = 43;
pub const SYS_NOTIFY: u64 = 52;
pub const SYS_NOTIFY_NEXT: u64 = 53;
pub const SYS_KEEP_SCREEN: u64 = 54;
pub const SYS_SCREENSHOT: u64 = 55;
pub const SYS_BUS_FILE: u64 = 56;
pub const SYS_RANDOM: u64 = 57;
pub const SYS_DATE: u64 = 58;
pub const SYS_PLAY: u64 = 59;
pub const SYS_MACHINE: u64 = 60;
pub const SYS_STOP: u64 = 61;
pub const SYS_CAMERA: u64 = 62;
pub const SYS_DRAG: u64 = 70;
pub const SYS_DROPPED: u64 = 71;
pub const SYS_OPEN_ITEM: u64 = 72;
const MAX_PRINT: u64 = 64 << 10;
const HEAP: u64 = 0x4200_0000;
const HEAP_MAX: u64 = 256 << 20;
const FAIL: u64 = u64::MAX; // -1
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// What programs may do with files. Paths are normalized and absolute.
pub trait Files {
    /// Size of a file; `None` if it is missing or a folder.
    fn size(&mut self, path: &str) -> Option<u32>;
    /// Reads from `offset`; `None` on an error.
    fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Option<usize>;
    /// Creates or replaces a file.
    fn write(&mut self, path: &str, data: &[u8]) -> bool;
    /// Calls `f(name, is_folder)` for each thing in `folder`; false if it
    /// is not a folder.
    fn list(&mut self, folder: &str, f: &mut dyn FnMut(&str, bool)) -> bool;
    /// What `path` is (file or folder) and its size.
    fn info(&mut self, path: &str) -> Result<jfs::Info, jfs::Error>;
    /// Writes `data` at `offset`, inside the file's size.
    fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), jfs::Error>;
    /// Adds `data` at the end of a file (made if missing).
    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error>;
    /// Cuts a file to its first `size` bytes.
    fn shrink(&mut self, path: &str, size: u32) -> Result<(), jfs::Error>;
    /// Returns once what `put` and `append` wrote is on the disk for sure.
    fn sync(&mut self) -> Result<(), jfs::Error>;
    /// Creates or replaces a file.
    fn create(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error>;
    fn make_folder(&mut self, path: &str) -> Result<(), jfs::Error>;
    /// Deletes a file or an empty folder.
    fn delete(&mut self, path: &str) -> Result<(), jfs::Error>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), jfs::Error>;
    /// Moves `from` to `to`, in place of what is there.
    fn replace(&mut self, from: &str, to: &str) -> Result<(), jfs::Error>;
    /// Makes the link `path`, naming `target`.
    fn make_link(&mut self, path: &str, target: &[u8]) -> Result<(), jfs::Error>;
}


struct Kernel {
    frames: FrameAllocator,
    root: u64,
    /// The page directory of jinxed's first GiB: every program has a copy.
    directory: u64,
}

/// Physical memory through the identity map.
pub struct Identity;

impl PhysMem for Identity {
    fn table(&mut self, frame: u64) -> &mut [u64; 512] {
        // SAFETY: frames come from the allocator and lie inside the identity map.
        unsafe { &mut *(frame as *mut [u64; 512]) }
    }
}

static mut KERNEL: Option<Kernel> = None;

/// A program's memory.
#[derive(Clone, Copy)]
pub struct Space {
    /// Its top-level page table.
    pub root: u64,
    pub entry: u64,
    /// The stack pointer it starts with.
    pub start_rsp: u64,
    /// A Linux program's state (`lx::Lx`, in frames of its own), or 0.
    pub linux: u64,
    /// An i386 program: it runs in compatibility mode.
    pub compat: bool,
    /// The end of its code, from `jx::BASE`: only read and run.
    code_end: u64,
    image_end: u64,
    stack_bottom: u64,
    stack_top: u64,
    /// Its heap, the next free byte of it, and the end of its mapped pages.
    heap: u64,
    heap_next: u64,
    heap_end: u64,
    args: u64,
    pub cwd: Path,
}

impl Space {
    /// Where the memory of a `.jx` program is: its image, its stack, its
    /// heap.
    pub fn areas(&self) -> [(u64, u64); 3] {
        [(jx::BASE, self.image_end), (self.stack_bottom, self.stack_top), (self.heap, self.heap_end)]
    }
}

pub enum LoadError {
    OutOfMemory,
    /// The program file could not be read.
    ReadError,
}

/// Hands jinxed's memory to the program loader. Call once, after paging is on.
pub fn init(mut frames: FrameAllocator, mut tables: PageTables) {
    let root = tables.root();
    // Page tables for all that jinxed may map later (`mmio`, `fb`): programs
    // see it through these, not through their copy of the directory.
    for virt in (crate::mmio::MMIO_VIRT..jinxed::linux::USER_LOW).step_by(HUGE_PAGE as usize) {
        tables.map(&mut Identity, &mut frames, virt, 0, 0).expect("no frame for page tables");
        tables.unmap_entry(&mut Identity, virt);
    }
    let pdpt = Identity.table(root)[0] & ADDR_MASK;
    let directory = Identity.table(pdpt)[0] & ADDR_MASK;
    unsafe { *addr_of_mut!(KERNEL) = Some(Kernel { frames, root, directory }) };
}

fn kernel() -> &'static mut Kernel {
    unsafe { (*addr_of_mut!(KERNEL)).as_mut().expect("process::init not called") }
}

pub fn frames() -> &'static mut FrameAllocator {
    &mut kernel().frames
}

/// The kernel's own page tables (jsh's task uses them).
pub fn kernel_root() -> u64 {
    kernel().root
}

/// arcane's files, as programs see them: jfs, and what `media` has under
/// `/arcane/usb` and is not closed to them.
pub(crate) fn files() -> &'static mut dyn Files {
    static mut TREE: Tree = Tree;
    // SAFETY: nothing in it; jinxed runs one thing at a time.
    unsafe { &mut *core::ptr::addr_of_mut!(TREE) }
}

use jinxed::fat::Change;
use jinxed::linux::notify::Did;

struct Tree;

impl Tree {
    /// What `path` is before a change. On a stick, only if some program wants
    /// to hear of changes: it may have to be read.
    fn watched(&mut self, path: &str) -> Option<jfs::Kind> {
        if fs::someone_watches() || !jinxed::fs::is_media(path) { self.info(path).ok().map(|i| i.kind) } else { None }
    }

    /// Change `c`, on a stick or on jfs.
    fn change(c: Change, path: &str, f: impl FnOnce(&mut disk::Files) -> Result<(), jfs::Error>) -> Result<(), jfs::Error> {
        fs::touched(path);
        match jinxed::fs::media_change(c) {
            Some(r) => r,
            None => f(disk::files()),
        }
    }
}

impl Files for Tree {
    fn size(&mut self, path: &str) -> Option<u32> {
        match self.info(path) {
            Ok(i) if i.kind == jfs::Kind::File => Some(i.size),
            _ => None,
        }
    }

    fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Option<usize> {
        if crate::media::closed(path) {
            return None;
        }
        let n = match jinxed::fs::mounted().and_then(|m| (m.read)(path, offset, buf)) {
            Some(r) => r.ok(),
            None => Files::read(disk::files(), path, offset, buf),
        }?;
        shared::read(path, offset as u64, &mut buf[..n]);
        Some(n)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        self.create(path, data).is_ok()
    }

    fn list(&mut self, folder: &str, f: &mut dyn FnMut(&str, bool)) -> bool {
        if crate::media::closed(folder) {
            return false;
        }
        let Some(m) = jinxed::fs::mounted() else { return Files::list(disk::files(), folder, f) };
        match (m.list)(folder, f) {
            Some(r) => r.is_ok(),
            None => {
                let ok = Files::list(disk::files(), folder, f);
                if ok {
                    (m.more)(folder, &mut |name| f(name, true));
                }
                ok
            }
        }
    }

    fn info(&mut self, path: &str) -> Result<jfs::Info, jfs::Error> {
        if crate::media::closed(path) {
            return Err(jfs::Error::Protected);
        }
        match jinxed::fs::mounted().and_then(|m| (m.info)(path)) {
            Some(r) => r,
            None => Files::info(disk::files(), path),
        }
    }

    fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), jfs::Error> {
        let r = Tree::change(Change::Put(path, offset, data), path, |f| Files::put(f, path, offset, data));
        disk::changed();
        r?;
        shared::wrote(path, offset as u64, data);
        fs::did(path, Did::Wrote);
        Ok(())
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error> {
        let was = self.watched(path);
        let r = Tree::change(Change::Append(path, data), path, |f| Files::append(f, path, data));
        disk::changed();
        r?;
        shared::changed(path, Some(data));
        if was.is_none() {
            fs::did(path, Did::Made { folder: false });
        }
        fs::did(path, Did::Wrote);
        Ok(())
    }

    fn shrink(&mut self, path: &str, size: u32) -> Result<(), jfs::Error> {
        if jinxed::fs::is_media(path) {
            return Err(jfs::Error::Protected);
        }
        fs::touched(path);
        Files::shrink(disk::files(), path, size)?;
        shared::resized(path);
        fs::did(path, Did::Wrote);
        Ok(())
    }

    fn sync(&mut self) -> Result<(), jfs::Error> {
        // Sticks are flushed after each change.
        Files::sync(disk::files())
    }

    fn create(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error> {
        let was = self.watched(path);
        Tree::change(Change::Write(path, data), path, |f| Files::create(f, path, data))?;
        shared::changed(path, None);
        if was.is_none() {
            fs::did(path, Did::Made { folder: false });
        }
        if was.is_some() || !data.is_empty() {
            fs::did(path, Did::Wrote);
        }
        // A whole file written at once is finished (a Linux program makes
        // it empty, and closes it later).
        if !data.is_empty() {
            fs::did(path, Did::Closed);
        }
        Ok(())
    }

    fn make_folder(&mut self, path: &str) -> Result<(), jfs::Error> {
        Tree::change(Change::Folder(path), path, |f| Files::make_folder(f, path))?;
        fs::did(path, Did::Made { folder: true });
        Ok(())
    }

    fn delete(&mut self, path: &str) -> Result<(), jfs::Error> {
        let folder = self.watched(path) == Some(jfs::Kind::Folder);
        let place = lx_files::place(path);
        Tree::change(Change::Delete(path), path, |f| Files::delete(f, path))?;
        opens::shift(path, place, false);
        fs::did(path, Did::Deleted { folder });
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), jfs::Error> {
        fs::touched(to);
        let folder = self.watched(from) == Some(jfs::Kind::Folder);
        let place = lx_files::place(from);
        Tree::change(Change::Rename(from, to), from, |f| Files::rename(f, from, to))?;
        opens::shift(from, place, false);
        opens::shift(to, lx_files::place(to), true);
        fs::did(from, Did::Renamed { to, folder });
        Ok(())
    }

    fn replace(&mut self, from: &str, to: &str) -> Result<(), jfs::Error> {
        if jinxed::fs::is_media(from) || jinxed::fs::is_media(to) {
            // shortcut: a power cut between the two loses the old `to`,
            // until fat.rs can swap two files' entries.
            self.delete(to)?;
            return self.rename(from, to);
        }
        fs::touched(from);
        fs::touched(to);
        let folder = self.watched(from) == Some(jfs::Kind::Folder);
        let place = lx_files::place(from);
        Files::replace(disk::files(), from, to)?;
        opens::shift(from, place, false);
        fs::did(from, Did::Renamed { to, folder });
        Ok(())
    }

    fn make_link(&mut self, path: &str, target: &[u8]) -> Result<(), jfs::Error> {
        // FAT has no links.
        if jinxed::fs::is_media(path) {
            return Err(jfs::Error::Protected);
        }
        Files::make_link(disk::files(), path, target)?;
        fs::did(path, Did::Made { folder: false });
        Ok(())
    }
}

fn pages(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE)
}

/// Where jinxed reaches the frame at `frame` (from `frames()`).
pub fn frame_ptr(frame: u64) -> *mut u8 {
    (frame + frames().user_offset(frame)) as *mut u8
}

/// A zeroed frame for a program's page, from high memory while there is
/// some.
pub(crate) fn user_frame() -> Option<u64> {
    let frame = frames().alloc_user()?;
    // SAFETY: a frame of its own, reached through identity or PHYS_BASE.
    unsafe { core::ptr::write_bytes(frame_ptr(frame), 0, PAGE as usize) };
    Some(frame)
}

pub(crate) fn zeroed_frame() -> Option<u64> {
    let frame = frames().alloc()?;
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE as usize) };
    Some(frame)
}

/// Maps one fresh zeroed user page at `virt` in the space at `root`: data,
/// until `set_flags`.
fn map_zeroed(root: u64, virt: u64) -> bool {
    let Some(frame) = user_frame() else { return false };
    let fa = frames();
    if PageTables::from_root(root).map(&mut Identity, fa, virt, frame, USER | WRITABLE | NO_EXEC).is_err() {
        fa.free(frame);
        return false;
    }
    true
}

/// Bump allocation on the heap: `[len][n zeroed bytes]`, 8-aligned. The
/// space must be the one loaded in CR3.
fn heap_alloc(s: &mut Space, n: u64) -> Option<u64> {
    let size = n.checked_add(8 + 7)? & !7;
    let end = s.heap_next.checked_add(size)?;
    if end > s.heap + HEAP_MAX {
        return None;
    }
    while s.heap_end < end {
        if !map_zeroed(s.root, s.heap_end) {
            return None;
        }
        s.heap_end += PAGE;
    }
    let at = s.heap_next;
    s.heap_next = end;
    arch::open_user();
    // SAFETY: just mapped, inside the program's heap, in the loaded space.
    unsafe { *(at as *mut u64) = n };
    Some(at)
}

/// Makes a new address space and loads `program` in it, with its arguments
/// on its heap. `cwd` is its folder.
pub fn load(program: &Program, cwd: &Path) -> Result<Space, LoadError> {
    if let Some(image) = &program.linux {
        return crate::lx::load(program, image, cwd);
    }
    let root = new_root().ok_or(LoadError::OutOfMemory)?;

    let header = program.header;
    let image_pages = pages(header.image_size as u64 + header.zero_size as u64).max(1);
    let stack_pages = pages(header.stack_size as u64);
    // Its image is where it was linked; its stack and its heap are where no
    // one can tell: 4 MiB and 16 MiB to choose from.
    let mut random = [0u8; 4];
    crate::rng::bytes(&mut random);
    let random = u32::from_le_bytes(random) as u64;
    let stack_top = jx::STACK_TOP - random % 1024 * PAGE;
    let heap = HEAP + (random >> 16) % 4096 * PAGE;
    let mut s = Space {
        root,
        entry: jx::BASE + header.entry as u64,
        start_rsp: stack_top,
        linux: 0,
        compat: false,
        code_end: jx::BASE + header.code_size as u64,
        image_end: jx::BASE + image_pages * PAGE,
        stack_bottom: stack_top - stack_pages * PAGE,
        stack_top,
        heap,
        heap_next: heap,
        heap_end: heap,
        args: 0,
        cwd: *cwd,
    };
    // Fill it through its own addresses.
    let saved = arch::cr3();
    unsafe { arch::load_cr3(root) };
    let filled = arch::with_user(|| fill(&mut s, program));
    unsafe { arch::load_cr3(saved) };
    match filled {
        Ok(()) => Ok(s),
        Err(e) => {
            destroy(&s);
            Err(e)
        }
    }
}

/// New page tables for a program: its own down to the directory of the first
/// GiB, which holds jinxed's page tables (pages only jinxed may use) but for
/// `memory::WINDOW`, the program's.
pub fn new_root() -> Option<u64> {
    let fa = frames();
    if fa.free_count() < 3 {
        return None;
    }
    let (root, pdpt, directory) = (zeroed_frame()?, zeroed_frame()?, fa.alloc()?);
    let jinxed = *Identity.table(kernel().directory);
    *Identity.table(directory) = jinxed;
    Identity.table(root)[0] = pdpt | PRESENT | WRITABLE | USER;
    Identity.table(pdpt)[0] = directory | PRESENT | WRITABLE | USER;
    // jinxed's view of high memory (no USER right), all of it.
    let half = jinxed::memory::paging::KERNEL_HALF;
    let all = *Identity.table(kernel().root);
    Identity.table(root)[half..].copy_from_slice(&all[half..]);
    Some(root)
}

/// A Linux program's space: nothing of it is jx memory.
pub fn linux_space(root: u64, entry: u64, start_rsp: u64, linux: u64, cwd: &Path, compat: bool) -> Space {
    Space {
        root,
        entry,
        start_rsp,
        linux,
        compat,
        code_end: jx::BASE,
        image_end: jx::BASE,
        stack_bottom: jx::STACK_TOP,
        stack_top: jx::STACK_TOP,
        heap: HEAP,
        heap_next: HEAP,
        heap_end: HEAP,
        args: 0,
        cwd: *cwd,
    }
}

fn fill(s: &mut Space, program: &Program) -> Result<(), LoadError> {
    let body_len = program.header.image_size as u64;
    let path = program.path.as_str();
    let mut virt = jx::BASE;
    while virt < s.image_end {
        if !map_zeroed(s.root, virt) {
            return Err(LoadError::OutOfMemory);
        }
        let from = virt - jx::BASE;
        if from < body_len {
            let n = (body_len - from).min(PAGE) as usize;
            // SAFETY: the page just mapped, in the loaded space.
            let page = unsafe { core::slice::from_raw_parts_mut(virt as *mut u8, n) };
            if files().read(path, jx::HEADER_SIZE as u32 + from as u32, page) != Some(n) {
                return Err(LoadError::ReadError);
            }
        }
        // Its code is run, not written; a file that does not say what is
        // code can have both anywhere in it.
        let rights = if virt < s.code_end {
            USER
        } else if program.header.code_size == 0 && from < body_len {
            USER | WRITABLE
        } else {
            USER | WRITABLE | NO_EXEC
        };
        PageTables::from_root(s.root).set_flags(&mut Identity, virt, rights);
        virt += PAGE;
    }
    // What was written through the pages that are now read-only.
    // SAFETY: the space being filled, loaded again.
    unsafe { arch::load_cr3(s.root) };
    let mut virt = s.stack_bottom;
    while virt < s.stack_top {
        if !map_zeroed(s.root, virt) {
            return Err(LoadError::OutOfMemory);
        }
        virt += PAGE;
    }
    let args = program.args();
    let at = heap_alloc(s, args.len() as u64).ok_or(LoadError::OutOfMemory)?;
    // SAFETY: a fresh heap block of args.len() bytes after its length.
    unsafe { core::ptr::copy_nonoverlapping(args.as_ptr(), (at + 8) as *mut u8, args.len()) };
    s.args = at;
    Ok(())
}

/// Frees a program's memory and page tables. Its space must not be loaded.
pub fn destroy(s: &Space) {
    assert!(arch::cr3() != s.root, "freeing the page tables in use");
    PageTables::from_root(s.root).destroy_user(&mut Identity, frames());
    if s.linux != 0 {
        crate::lx::destroy(s.linux);
    }
}

/// True when `[addr, addr + len)` lies inside the program's memory.
fn in_program(s: &Space, addr: u64, len: u64) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    (addr >= jx::BASE && end <= s.image_end)
        || (addr >= s.stack_bottom && end <= s.stack_top)
        || (addr >= s.heap && end <= s.heap_end)
}

/// The bytes of a text or bytes value (`[len][bytes]`) in program memory.
fn user_bytes(s: &Space, addr: u64) -> Option<&'static [u8]> {
    if !in_program(s, addr, 8) {
        return None;
    }
    arch::open_user();
    // SAFETY: checked to lie in program memory (the loaded space).
    let len = unsafe { *(addr as *const u64) };
    if !in_program(s, addr + 8, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts((addr + 8) as *const u8, len as usize) })
}

/// The same, for jinxed to write in: not in the program's code, where a
/// write would be jinxed's own fault.
fn user_room(s: &Space, addr: u64) -> Option<&'static mut [u8]> {
    let bytes = user_bytes(s, addr).filter(|b| !(jx::BASE..s.code_end).contains(&(b.as_ptr() as u64)))?;
    // SAFETY: `user_bytes` checked it; one task at a time runs, and no
    // program has two of these at once over the same bytes.
    Some(unsafe { core::slice::from_raw_parts_mut(bytes.as_ptr() as *mut u8, bytes.len()) })
}

fn user_text(s: &Space, addr: u64) -> Option<&'static str> {
    core::str::from_utf8(user_bytes(s, addr)?).ok()
}

/// Reads the file at `path` from `at` on, a MiB at a time, the others going
/// on between: how many bytes, or `FAIL`, also when the file got another
/// size meanwhile: half a file must not pass for all of it. (The program's
/// memory stays: it has no threads.)
/// shortcut: a file written anew at the same size meanwhile is not noticed;
/// compare its place on the disk if a program must know.
fn read_all(path: &str, at: u32, buf: &mut [u8]) -> u64 {
    const PART: usize = 1 << 20;
    let size = || files().size(path);
    let was = size();
    let mut done = 0;
    loop {
        let end = buf.len().min(done + PART);
        let Some(n) = at.checked_add(done as u32).and_then(|at| files().read(path, at, &mut buf[done..end])) else {
            return FAIL;
        };
        done += n;
        if done < end || done == buf.len() {
            return done as u64;
        }
        sched::yield_now();
        if size() != was {
            return FAIL;
        }
    }
}

/// A path given by the program (text), resolved against its folder.
fn user_path(s: &Space, addr: u64) -> Option<Path> {
    let text = user_text(s, addr)?;
    if text.is_empty() {
        return None;
    }
    // What a Linux program deleted and still has open is its own.
    fs::resolve(&s.cwd, text).ok().filter(|p| !jinxed::linux::opens::is_gone(p.as_str()))
}

/// `spawn(program, args)`: the new task's id.
/// `asks`: 0, or 1 more than the number of the bus connection whose program
/// asked for it: it is then one of that program's.
fn spawn(s: &Space, name: u64, args: u64, asks: u64) -> Option<u32> {
    let (name, args) = (user_text(s, name)?, user_text(s, args)?);
    let mut program = jsh::find_program(&s.cwd, name, disk::files()).ok()?;
    if !program.set_args(args) {
        return None;
    }
    let id = sched::spawn(&program, &s.cwd, false).ok()?;
    if let Some(group) = asks.checked_sub(1).and_then(|i| crate::lx::bus::group(i as usize)) {
        sched::set_group(id, group);
    }
    Some(id)
}

/// Starts the program at `path` for the user: jsh's, as with `go`, so its
/// window comes in front and no one has to wait for it.
pub fn launch(path: &str, args: &str) -> Option<u32> {
    let home = Path::from_str(fs::HOME)?;
    let mut program = jsh::find_program(&home, path, disk::files()).ok()?;
    if !program.set_args(args) {
        return None;
    }
    let id = sched::launch(&program, &home).ok()?;
    jinxed::launchers::started(path, args, id);
    ui::launched(id);
    Some(id)
}

/// `sound(b, n)`: queues all of it, waiting while the stream is full.
fn play(mut data: &[u8]) -> u64 {
    let total = data.len() as u64;
    let me = sched::current_id();
    loop {
        let Some(n) = sound::push(me, data) else { return FAIL };
        data = &data[n..];
        if data.is_empty() {
            return total;
        }
        // About 160 samples play in 10 ms.
        sched::sleep(10);
    }
}

/// Who uses the machine, in `buf` (`jinxed::watch`).
fn machine(buf: &mut [u8]) -> Option<usize> {
    let f = frames();
    let (high_free, high) = f.high_counts();
    let mut cpu = [0; 3];
    for (_, spent) in crate::lx::procfs::spent() {
        cpu.iter_mut().zip(spent).for_each(|(all, one)| *all += one);
    }
    let [received, _, sent, _] = netdev::traffic();
    let m = watch::Machine {
        ms: sched::now_ms(),
        cpu,
        memory: [(f.total_count() + high) * PAGE, (f.free_count() + high_free) * PAGE],
        net: [received, sent],
        disk: [0, 1].map(|i| crate::block::MOVED[i].load(Relaxed)),
        heat: crate::power::state().temperature.map_or(0, |t| t.max(0) as u64),
    };
    let me = sched::current_slot();
    let live = |t: &jinxed::tasks::Task| !t.thread && !matches!(t.state, jinxed::tasks::State::Ended(_));
    let programs = sched::tasks().filter(|(_, t)| live(t)).map(|(slot, t)| {
        let linux = sched::linux_of(slot) != 0;
        let spent = if linux { crate::lx::jobs::cpu(slot) } else { cputime::of(slot) };
        let kind = match () {
            _ if t.id == 0 => 'j',
            _ if slot == me => 'm',
            _ if hajime::is_service(t.id) => 's',
            _ if linux => 'l',
            _ => 'a',
        };
        (t.id, kind, spent.iter().sum(), crate::lx::procfs::resident(slot), t.name())
    });
    watch::tell(buf, &m, programs)
}

/// Where the output of the program jsh runs goes instead of the screen
/// (`run prog | ...`, `run prog > file`): a buffer, what it holds, and
/// whether more came than it holds.
struct Kept {
    at: *mut u8,
    room: usize,
    len: usize,
    over: bool,
    group: u32,
}

// SAFETY (all uses): one CPU, and only jsh's task sets or takes it, while
// programs only add to it between.
static mut KEPT: Option<Kept> = None;

/// Keeps what program `group` writes in `buf` (owned by jsh, alive until
/// `keep_end`) instead of showing it.
pub fn keep_start(buf: &mut [u8], group: u32) {
    unsafe { *core::ptr::addr_of_mut!(KEPT) = Some(Kept { at: buf.as_mut_ptr(), room: buf.len(), len: 0, over: false, group }) };
}

/// Stops keeping: how much was kept, and whether more came.
pub fn keep_end() -> (usize, bool) {
    unsafe { (*core::ptr::addr_of_mut!(KEPT)).take() }.map_or((0, false), |k| (k.len, k.over))
}

/// Does what the running program writes show on the screen (not in a log,
/// nor in what `keep_start` keeps)?
pub(crate) fn on_screen() -> bool {
    // SAFETY: see KEPT.
    let kept = unsafe { &*core::ptr::addr_of!(KEPT) };
    let me = sched::current_id();
    !hajime::is_service(me) && !kept.as_ref().is_some_and(|k| sched::jsh_foreground_group(me) == Some(k.group))
}

/// A program's output: to its log if it is a service, kept if jsh asked
/// (shortcut: what it writes to stderr is kept too, as tty::write does not
/// tell them apart), else on screen.
pub(crate) fn output(s: &str) {
    if hajime::output(s) {
        return;
    }
    // SAFETY: see KEPT.
    let kept = unsafe { &mut *core::ptr::addr_of_mut!(KEPT) };
    if let Some(k) = kept.as_mut().filter(|k| sched::jsh_foreground_group(sched::current_id()) == Some(k.group)) {
        let n = s.floor_char_boundary(k.room - k.len);
        // SAFETY: within the buffer keep_start was given.
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), k.at.add(k.len), n) };
        k.len += n;
        k.over |= n < s.len();
        return;
    }
    console::program_write(s);
}

struct Output;

impl core::fmt::Write for Output {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        output(s);
        Ok(())
    }
}

/// A network result for a program: the value, or the error's negative code.
fn net_result(r: Result<u64, NetError>) -> u64 {
    r.unwrap_or_else(|e| e.code() as u64)
}

#[no_mangle]
extern "C" fn jinxed_syscall(number: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    let _kernel = crate::cpus::enter();
    let _jinxed = crate::cputime::enter();
    let Some(s) = sched::current_space() else { return FAIL };
    if s.linux != 0 {
        sched::crashed(lang::key!("arcane system call from a Linux program"), 0, 0);
    }
    match number {
        SYS_PRINT => {
            if a2 > MAX_PRINT || !in_program(s, a1, a2) {
                return FAIL;
            }
            arch::open_user();
            // SAFETY: checked to lie in the program's mapped pages.
            let bytes = unsafe { core::slice::from_raw_parts(a1 as *const u8, a2 as usize) };
            let mut buf = [0u8; 128];
            let mut at = 0;
            while at < bytes.len() {
                // Let the others run between pieces of a long text.
                if at > 0 {
                    sched::yield_now();
                }
                let n = (bytes.len() - at).min(buf.len());
                buf[..n].copy_from_slice(&bytes[at..at + n]);
                let text = jinxed::latin::clean(&mut buf[..n], at + n < bytes.len());
                output(text);
                at += text.len();
            }
            0
        }
        SYS_PRINT_INT => {
            let _ = write!(Output, "{}", a1 as i64);
            0
        }
        SYS_EXIT => sched::end_current(Outcome::Exited(a1 as i64)),
        SYS_ALLOC => match heap_alloc(s, a1) {
            Some(at) => at,
            None => sched::end_current(Outcome::OutOfMemory),
        },
        SYS_FILE_SIZE => match user_path(s, a1) {
            Some(p) if !fs::is_private(p.as_str()) => files().size(p.as_str()).map_or(FAIL, |n| n as u64),
            _ => FAIL,
        },
        SYS_READ_FILE => match (user_path(s, a1), user_room(s, a2)) {
            (Some(p), Some(buf)) if !fs::is_private(p.as_str()) => {
                read_all(p.as_str(), 0, buf)
            }
            _ => FAIL,
        },
        SYS_WRITE_FILE => match (user_path(s, a1), user_bytes(s, a2)) {
            (Some(p), Some(buf)) if a3 <= buf.len() as u64 && fs::program_may_write(p.as_str()) => {
                // shortcut: in one go, nothing else runs meanwhile; into a
                // file beside it, a MiB at a time, once programs write large ones.
                if files().write(p.as_str(), &buf[..a3 as usize]) { 0 } else { FAIL }
            }
            _ => FAIL,
        },
        SYS_ARGS => s.args,
        SYS_SOUND => match user_bytes(s, a1) {
            Some(buf) if a2 <= buf.len() as u64 => play(&buf[..a2 as usize]),
            _ => FAIL,
        },
        SYS_WINDOW => match user_text(s, a3) {
            Some(title) if ui::open_window(sched::current_id(), a1 as i64, a2 as i64, title) => 0,
            _ => FAIL,
        },
        SYS_DRAW => match user_bytes(s, a1) {
            Some(buf) if ui::draw_window(sched::current_id(), buf) => 0,
            _ => FAIL,
        },
        SYS_EVENT => ui::next_event(sched::current_id()),
        SYS_WINDOW_SIZE => ui::window_size(sched::current_id()),
        SYS_LIST => match (user_path(s, a1), user_room(s, a2)) {
            (Some(p), Some(buf)) => {
                let folder = p.as_str();
                fs::list_lines(folder, buf, |f| files().list(folder, f)).map_or(FAIL, |n| n as u64)
            }
            _ => FAIL,
        },
        SYS_CLIP_SET => match user_text(s, a1) {
            Some(text) if ui::has_keys(sched::current_id()) && ui::clip().set(text) => 0,
            _ => FAIL,
        },
        SYS_CLIP_GET => match user_room(s, a1) {
            Some(buf) if ui::has_keys(sched::current_id()) => ui::clip().read(buf) as u64,
            _ => FAIL,
        },
        SYS_MAKE_FOLDER => match user_path(s, a1) {
            Some(p) if fs::program_may_write(p.as_str()) && !fs::is_mount(p.as_str()) => {
                fs::change_code(files().make_folder(p.as_str())) as u64
            }
            Some(_) => fs::change_code(Err(jfs::Error::Protected)) as u64,
            None => FAIL,
        },
        SYS_MAKE_LINK => match (user_path(s, a1), user_bytes(s, a2)) {
            (Some(p), Some(to)) if fs::program_may_write(p.as_str()) => fs::change_code(files().make_link(p.as_str(), to)) as u64,
            (Some(_), Some(_)) => fs::change_code(Err(jfs::Error::Protected)) as u64,
            _ => FAIL,
        },
        SYS_DELETE => match user_path(s, a1) {
            // A Linux program that has it open keeps it.
            Some(p) if fs::program_may_remove(p.as_str()) => {
                fs::change_code(if opens::park(&p).is_some() { Ok(()) } else { files().delete(p.as_str()) }) as u64
            }
            Some(_) => fs::change_code(Err(jfs::Error::Protected)) as u64,
            None => FAIL,
        },
        SYS_RENAME => match (user_path(s, a1), user_path(s, a2)) {
            (Some(from), Some(to)) => {
                let ok = fs::program_may_remove(from.as_str()) && fs::program_may_write(to.as_str()) && !fs::is_mount(to.as_str());
                let done = if ok { files().rename(from.as_str(), to.as_str()) } else { Err(jfs::Error::Protected) };
                if done.is_ok() {
                    opens::rename(&from, &to);
                }
                fs::change_code(done) as u64
            }
            _ => FAIL,
        },
        SYS_READ_AT => match (user_path(s, a1), user_room(s, a2), u32::try_from(a3)) {
            (Some(p), Some(buf), Ok(at)) if !fs::is_private(p.as_str()) => {
                read_all(p.as_str(), at, buf)
            }
            _ => FAIL,
        },
        SYS_RUN_APART => user_text(s, a1)
            .and_then(|text| {
                let run = text.lines().find_map(|l| l.strip_prefix("run\t"))?;
                sched::spawn_loaded(jfs::name(run), || crate::lx::load_apart(text)).ok()
            })
            .map_or(FAIL, |id| id as u64),
        // `files << 40 | connection << 32 | bytes`, -1 when nothing came in `a2` ms,
        // -2 when nothing is left of what it runs apart.
        SYS_BUS_NEXT => match user_room(s, a1) {
            Some(buf) if !buf.is_empty() => match crate::lx::bus::next(buf, sched::now_ms() + a2) {
                crate::lx::bus::Next::Bytes(i, files, n) => (files as u64) << 40 | (i as u64) << 32 | n as u64,
                crate::lx::bus::Next::Late => FAIL,
                crate::lx::bus::Next::Ended => FAIL - 1,
            },
            _ => FAIL,
        },
        SYS_BUS_SEND => user_bytes(s, a2).and_then(|b| crate::lx::bus::send(a1 as usize, b)).map_or(FAIL, |n| n as u64),
        SYS_SHOW => match user_path(s, a1) {
            Some(p) if crate::lx::show(&p) => 0,
            _ => FAIL,
        },
        SYS_NOTIFY => user_text(s, a1).and_then(|t| ui::notes::send(sched::current_id(), t)).map_or(FAIL, |id| id as u64),
        SYS_NOTIFY_NEXT => ui::notes::next_event(sched::current_id()).unwrap_or(FAIL),
        // 1 while the screen is locked.
        SYS_KEEP_SCREEN => ui::idle::keep(sched::current_id(), a1 != 0) as u64,
        SYS_SCREENSHOT => match user_room(s, a1).filter(|b| b.len() >= 64).and_then(|b| Some((b, ui::shot::take_for(sched::current_id())?))) {
            Some((buf, path)) => {
                let path = path.as_str().as_bytes();
                buf[..path.len()].copy_from_slice(path);
                path.len() as u64
            }
            None => FAIL,
        },
        // The files that came with a connection's bytes (`lx::bus`).
        SYS_BUS_FILE => user_room(s, a2).and_then(|b| crate::lx::bus::file(a1 as u32 as usize, (a1 >> 32) as u32, b)).map_or(FAIL, |n| n as u64),
        SYS_RANDOM => match user_room(s, a1).filter(|b| b.len() <= 4096) {
            Some(b) => {
                crate::rng::bytes(b);
                0
            }
            None => FAIL,
        },
        // Seconds since 1970, by the clock on the wall.
        SYS_DATE => crate::rtc::now().unix() as u64,
        // `frames still to play << 32 | bytes taken`, never waiting.
        SYS_PLAY => user_bytes(s, a1)
            .and_then(|b| sound::play(sched::current_id(), b, a2 & 1 != 0, a2 & 2 != 0))
            .map_or(FAIL, |(n, queued)| (queued as u64) << 32 | n as u64),
        // Who runs, and what each uses, is only for the user: for arcane's
        // own programs, started by no other.
        SYS_MACHINE => match user_room(s, a1) {
            Some(buf) if sched::trusted() => machine(buf).map_or(FAIL, |n| n as u64),
            _ => FAIL,
        },
        // What jsh's `stop` does, for the window the user is in.
        SYS_STOP => match u32::try_from(a1) {
            Ok(id) if sched::trusted() && ui::has_keys(sched::current_id()) && sched::stop(id).is_ok() => 0,
            _ => FAIL,
        },
        SYS_CAMERA => crate::camera::call(a1, a2, user_room(s, a2).filter(|_| a1 == 2)),
        SYS_DRAG => match (user_path(s, a1), user_text(s, a2), user_bytes(s, a3)) {
            (Some(p), Some(openers), Some(px)) if fs::may_drag(sched::trusted(), p.as_str(), files().info(p.as_str()).map(|i| i.kind)) && ui::carry::start(sched::current_id(), p, openers, px) => 0,
            _ => FAIL,
        },
        // Once, and only for the program whose window it was dropped on.
        SYS_DROPPED => match (user_room(s, a1), ui::carry::take(sched::current_id())) {
            (Some(buf), Some(p)) if buf.len() >= p.as_str().len() => {
                buf[..p.as_str().len()].copy_from_slice(p.as_str().as_bytes());
                p.as_str().len() as u64
            }
            _ => FAIL,
        },
        SYS_OPEN_ITEM => match user_text(s, a1) {
            Some(what) if ui::has_keys(sched::current_id()) && ui::open_item(what) => 0,
            _ => FAIL,
        },
        SYS_ENDED => u32::try_from(a1).map_or(1, |id| sched::has_ended(id) as u64),
        SYS_ALONE if a1 != 0 => user_path(s, a1).is_some_and(|p| !crate::lx::in_use(p.as_str())) as u64,
        SYS_ALONE => sched::alone() as u64,
        SYS_RESIZE => if ui::resize_window(sched::current_id(), a1, a2) { 0 } else { FAIL },
        SYS_FULL_PATH => match (user_path(s, a1), user_room(s, a2)) {
            (Some(p), Some(buf)) if buf.len() >= p.as_str().len() => {
                buf[..p.as_str().len()].copy_from_slice(p.as_str().as_bytes());
                p.as_str().len() as u64
            }
            _ => FAIL,
        },
        SYS_APPEND => match (user_path(s, a1), user_bytes(s, a2)) {
            (Some(p), Some(buf)) if fs::program_may_write(p.as_str()) => {
                let r = files().append(p.as_str(), buf);
                if r.is_ok() {
                    fs::did(p.as_str(), Did::Closed);
                }
                fs::change_code(r) as u64
            }
            (Some(_), Some(_)) => fs::change_code(Err(jfs::Error::Protected)) as u64,
            _ => FAIL,
        },
        // Only from the window with the keys: a program in the background
        // cannot bring windows in front of the user's.
        SYS_LAUNCH => match (user_path(s, a1), user_text(s, a2)) {
            (Some(p), Some(args)) if ui::has_keys(sched::current_id()) => launch(p.as_str(), args).map_or(FAIL, |id| id as u64),
            _ => FAIL,
        },
        SYS_CONNECT => net_result(match user_text(s, a1) {
            Some(host) => netdev::connect(sched::current_id(), host, a2),
            None => Err(NetError::BadArgument),
        }),
        SYS_SEND => net_result(match user_bytes(s, a2) {
            Some(buf) if a3 <= buf.len() as u64 => netdev::send(sched::current_id(), a1, &buf[..a3 as usize]),
            _ => Err(NetError::BadArgument),
        }),
        SYS_RECEIVE => net_result(match user_room(s, a2) {
            Some(buf) => netdev::receive(sched::current_id(), a1, buf),
            None => Err(NetError::BadArgument),
        }),
        SYS_CLOSE => {
            netdev::close(sched::current_id(), a1);
            0
        }
        SYS_PING => net_result(match user_text(s, a1) {
            Some(host) => netdev::ping(host),
            None => Err(NetError::BadArgument),
        }),
        SYS_NET_STATUS => netdev::status() as u64,
        SYS_CONNECT_TLS => net_result(match user_text(s, a1) {
            Some(host) => netdev::connect_tls(sched::current_id(), host, a2),
            None => Err(NetError::BadArgument),
        }),
        SYS_YIELD => {
            sched::yield_now();
            0
        }
        SYS_SLEEP => {
            sched::sleep(a1 as i64);
            0
        }
        SYS_TIME => sched::now_ms(),
        SYS_SPAWN => spawn(s, a1, a2, a3).map_or(FAIL, |id| id as u64),
        SYS_WAIT => match u32::try_from(a1) {
            Ok(id) => sched::wait(id).map_or(FAIL, |code| code as u64),
            Err(_) => FAIL,
        },
        _ => FAIL,
    }
}
