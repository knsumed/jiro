//! The arcane file system at boot: jfs on the image arcane-boot loaded into
//! memory (from a USB stick or a CD), or on the disk (NVMe, SATA or IDE), or, when there is
//! no usable disk, on an empty RAM disk. In memory, files are lost at power
//! off.

use core::ptr::addr_of_mut;

use jfs::{Disk, Error, Table, Volume, SECTOR};
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{inside, MemRegion, IMAGE, PAGE, WINDOW};

use crate::block::Blk;
use jinxed::sectors::{slots_for, Cache, Set, MIN_SLOTS};

const RAM_FRAMES: usize = 128;
const SECTORS_PER_FRAME: u32 = (PAGE as usize / SECTOR) as u32;

/// Sectors kept in frames (identity-mapped, so used through their address).
pub struct RamDisk {
    frames: [u64; RAM_FRAMES],
}

impl RamDisk {
    pub fn new(frames: &mut FrameAllocator) -> Option<RamDisk> {
        let mut d = RamDisk { frames: [0; RAM_FRAMES] };
        for f in d.frames.iter_mut() {
            *f = frames.alloc()?;
            unsafe { core::ptr::write_bytes(*f as *mut u8, 0, PAGE as usize) };
        }
        Some(d)
    }

    fn sectors(&self) -> u32 {
        RAM_FRAMES as u32 * SECTORS_PER_FRAME
    }

    fn at(&self, lba: u32) -> Result<*mut u8, Error> {
        let frame = self.frames.get((lba / SECTORS_PER_FRAME) as usize).ok_or(Error::Io)?;
        Ok((frame + (lba % SECTORS_PER_FRAME) as u64 * SECTOR as u64) as *mut u8)
    }
}

/// The jfs image arcane-boot loaded: `sectors` sectors at `base`
/// (identity-mapped, outside the frames jinxed hands out).
pub struct Image {
    base: u64,
    sectors: u32,
}

impl Image {
    /// Where the `bytes` from sector `lba` on are, if inside.
    fn at(&self, lba: u32, bytes: usize) -> Result<*mut u8, Error> {
        let lba = in_part(0, self.sectors, lba, bytes)?;
        Ok((self.base + lba as u64 * SECTOR as u64) as *mut u8)
    }
}

pub enum Drive {
    Whole(Blk),
    /// Part of the disk: `sectors` sectors from `start` (the jfs
    /// partition of an installed arcane).
    Part { blk: Blk, start: u32, sectors: u32 },
    Ram(RamDisk),
    Image(Image),
    /// Of so many sectors, before a sleep: after it the disk was not there,
    /// or not as it was. Nothing is read or written.
    Gone(u32),
}

impl Drive {
    pub fn in_memory(&self) -> bool {
        matches!(self, Drive::Ram(_) | Drive::Image(_))
    }

    pub fn is_on(&self, disk: &Blk) -> bool {
        matches!(self, Drive::Whole(b) | Drive::Part { blk: b, .. } if b.same(disk))
    }
}

/// The disk sector of partition sector `lba`, if the `bytes` from there on
/// are all inside.
fn in_part(start: u32, sectors: u32, lba: u32, bytes: usize) -> Result<u32, Error> {
    if lba as u64 + (bytes / SECTOR) as u64 > sectors as u64 {
        return Err(Error::Io);
    }
    start.checked_add(lba).ok_or(Error::Io)
}

impl Disk for Drive {
    fn sectors(&self) -> u32 {
        match self {
            Drive::Whole(d) => d.sectors(),
            Drive::Part { sectors, .. } => *sectors,
            Drive::Ram(r) => r.sectors(),
            Drive::Image(i) => i.sectors,
            Drive::Gone(n) => *n,
        }
    }

    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        self.read_many(lba, buf)
    }

    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error> {
        self.write_many(lba, buf)
    }

    fn read_many(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        match self {
            Drive::Whole(d) => cached_read(d, lba, buf),
            Drive::Part { blk, start, sectors } => cached_read(blk, in_part(*start, *sectors, lba, buf.len())?, buf),
            Drive::Ram(r) => {
                for (k, s) in buf.chunks_exact_mut(SECTOR).enumerate() {
                    let p = r.at(lba + k as u32)?;
                    unsafe { core::ptr::copy_nonoverlapping(p, s.as_mut_ptr(), SECTOR) };
                }
                Ok(())
            }
            Drive::Image(i) => {
                let p = i.at(lba, buf.len())?;
                unsafe { core::ptr::copy_nonoverlapping(p, buf.as_mut_ptr(), buf.len()) };
                Ok(())
            }
            Drive::Gone(_) => Err(Error::Io),
        }
    }

    fn write_many(&mut self, lba: u32, buf: &[u8]) -> Result<(), Error> {
        match self {
            Drive::Whole(d) => cached_write(d, lba, buf),
            Drive::Part { blk, start, sectors } => cached_write(blk, in_part(*start, *sectors, lba, buf.len())?, buf),
            Drive::Ram(r) => {
                for (k, s) in buf.chunks_exact(SECTOR).enumerate() {
                    let p = r.at(lba + k as u32)?;
                    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), p, SECTOR) };
                }
                Ok(())
            }
            Drive::Image(i) => {
                let p = i.at(lba, buf.len())?;
                unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), p, buf.len()) };
                Ok(())
            }
            Drive::Gone(_) => Err(Error::Io),
        }
    }

    fn flush(&mut self) -> Result<(), Error> {
        match self {
            Drive::Whole(d) | Drive::Part { blk: d, .. } => d.flush().map_err(|_| Error::Io),
            Drive::Ram(_) | Drive::Image(_) => Ok(()),
            Drive::Gone(_) => Err(Error::Io),
        }
    }

    fn block_shift(&self) -> u8 {
        match self {
            Drive::Whole(d) | Drive::Part { blk: d, .. } => d.shift(),
            Drive::Ram(_) | Drive::Image(_) | Drive::Gone(_) => 0,
        }
    }

    fn discard(&mut self, lba: u32, n: u32) {
        match self {
            Drive::Whole(d) => d.discard(lba, n),
            Drive::Part { blk, start, sectors } => {
                if let Ok(lba) = in_part(*start, *sectors, lba, n as usize * SECTOR) {
                    blk.discard(lba, n);
                }
            }
            Drive::Ram(_) | Drive::Image(_) | Drive::Gone(_) => {}
        }
    }
}

/// The disk's sectors read lately (jinxed uses one disk): reading a sector
/// from it costs much more than a copy, and programs read their files
/// a page at a time, each read walking the path from the root again.
static mut CACHE: Cache = Cache::none();

/// Takes the frames for the cache, as many as fit the PC's memory; fewer
/// when there are not enough in a row (or no cache).
fn make_cache(frames: &mut FrameAllocator) {
    let mut slots = slots_for((frames.total_count() + frames.high_counts().1) * PAGE);
    while slots >= MIN_SLOTS {
        let sets = slots / 2;
        let bytes = sets * 2 * SECTOR;
        let len = bytes + sets * size_of::<Set>();
        if let Some(at) = frames.alloc_contiguous((len as u64).div_ceil(PAGE)) {
            // SAFETY: fresh, identity-mapped, page-aligned frames, used only
            // here; a `Set` of zeros is empty. At boot, before any task.
            unsafe {
                let tags = (at as usize + bytes) as *mut Set;
                core::ptr::write_bytes(tags, 0, sets);
                *addr_of_mut!(CACHE) = Cache::new(
                    core::slice::from_raw_parts_mut(tags, sets),
                    core::slice::from_raw_parts_mut(at as *mut u8, bytes),
                );
            }
            return;
        }
        slots /= 2;
    }
}

/// The cache, for one disk call.
fn cache() -> &'static mut Cache<'static> {
    // SAFETY: jinxed runs one task at a time and never switches in the middle
    // of a disk call.
    unsafe { &mut *addr_of_mut!(CACHE) }
}

fn cached_read(disk: &Blk, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
    cache().read(lba, buf, |lba, buf| disk.read(lba, buf).map_err(|_| Error::Io))
}

fn cached_write(disk: &Blk, lba: u32, buf: &[u8]) -> Result<(), Error> {
    cache().write(lba, buf, |lba, buf| disk.write(lba, buf).map_err(|_| Error::Io))
}

pub type Files = Volume<'static, Drive>;

/// What programs may do with files: the jfs volume, through its paths.
impl crate::process::Files for Files {
    fn size(&mut self, path: &str) -> Option<u32> {
        match self.info(path) {
            Ok(i) if i.kind == jfs::Kind::File => Some(i.size),
            _ => None,
        }
    }

    fn read(&mut self, path: &str, offset: u32, buf: &mut [u8]) -> Option<usize> {
        Volume::read(self, path, offset, buf).ok()
    }

    fn write(&mut self, path: &str, data: &[u8]) -> bool {
        Volume::write(self, path, data).is_ok()
    }

    fn list(&mut self, folder: &str, f: &mut dyn FnMut(&str, bool)) -> bool {
        Volume::list(self, folder, |name, kind| f(name, kind == jfs::Kind::Folder)).is_ok()
    }

    fn info(&mut self, path: &str) -> Result<jfs::Info, jfs::Error> {
        Volume::info(self, path)
    }

    fn put(&mut self, path: &str, offset: u32, data: &[u8]) -> Result<(), jfs::Error> {
        Volume::put(self, path, offset, data)
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error> {
        Volume::append(self, path, data)
    }

    fn shrink(&mut self, path: &str, size: u32) -> Result<(), jfs::Error> {
        Volume::shrink(self, path, size)
    }

    fn sync(&mut self) -> Result<(), jfs::Error> {
        Volume::sync(self)
    }

    fn create(&mut self, path: &str, data: &[u8]) -> Result<(), jfs::Error> {
        Volume::write(self, path, data)
    }

    fn make_folder(&mut self, path: &str) -> Result<(), jfs::Error> {
        Volume::make_folder(self, path)
    }

    fn delete(&mut self, path: &str) -> Result<(), jfs::Error> {
        Volume::delete(self, path)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), jfs::Error> {
        Volume::rename(self, from, to)
    }

    fn replace(&mut self, from: &str, to: &str) -> Result<(), jfs::Error> {
        Volume::replace(self, from, to)
    }

    fn make_link(&mut self, path: &str, target: &[u8]) -> Result<(), jfs::Error> {
        Volume::make_link(self, path, target)
    }
}

/// The longest that what was added to a file, or written inside it, waits
/// before it is on the disk for sure.
const SYNC_MS: u64 = 1000;
/// How long a disk that refused is left alone: it may take seconds to fail.
const SYNC_AGAIN_MS: u64 = 30_000;
/// When jsh's task must do it.
static mut SYNC_AT: Option<u64> = None;

/// Has jsh sync the files soon, if there is something to sync. For a
/// change made by another task: jsh looks by itself (`next_due`).
pub fn changed() {
    // SAFETY: jinxed runs one thing at a time.
    let at = unsafe { &mut *addr_of_mut!(SYNC_AT) };
    if at.is_none() && files().unsynced() {
        *at = Some(crate::sched::now_ms() + SYNC_MS);
        crate::sched::wake_jsh();
    }
}

/// Syncs the files when it is time. Called by jsh's task.
pub fn poll() {
    crate::lx::shared::poll();
    crate::bluetooth::poll();
    // SAFETY: as in `changed`.
    let at = unsafe { &mut *addr_of_mut!(SYNC_AT) };
    if at.is_some_and(|t| t <= crate::sched::now_ms()) {
        *at = files().sync().err().map(|_| crate::sched::now_ms() + SYNC_AGAIN_MS);
    }
}

/// When jsh must wake to sync the files, or for `other` if that is sooner.
pub fn next_due(other: Option<u64>) -> Option<u64> {
    changed();
    // SAFETY: as in `changed`.
    let at = unsafe { SYNC_AT };
    let now = crate::lx::shared::due().then(crate::sched::now_ms);
    at.into_iter().chain(other).chain(now).min()
}

/// Where the files' table lives, and its table sectors: frames taken at
/// mount, for the disk's size (tens of MiB for a large one).
static mut TABLE: Option<(u64, u32)> = None;
static mut VOLUME: core::mem::MaybeUninit<Files> = core::mem::MaybeUninit::uninit();

/// The memory of a table of `sectors`, or None if there is not enough.
fn table(frames: &mut FrameAllocator, sectors: u32) -> Option<&'static mut Table> {
    // SAFETY: only `mount` calls this, at boot.
    let taken = unsafe { &mut *addr_of_mut!(TABLE) };
    // A failed mount gave the last one up.
    if let Some((at, n)) = taken.take() {
        frames.free_contiguous(at, pages(n));
    }
    let (at, t) = new_table(frames, sectors)?;
    *taken = Some((at, sectors));
    Some(t)
}

fn pages(table: u32) -> u64 {
    (Table::bytes(table) as u64).div_ceil(PAGE)
}

/// A new table, and its first frame.
fn new_table(frames: &mut FrameAllocator, sectors: u32) -> Option<(u64, &'static mut Table)> {
    // No disk reads into it by itself, so it may be high: jinxed's other
    // memory must stay low.
    let frame = frames.alloc_big(pages(sectors))?;
    let at = (frame + frames.user_offset(frame)) as *mut u8;
    // SAFETY: fresh, mapped, page-aligned frames, used only here.
    unsafe {
        core::ptr::write_bytes(at, 0, (pages(sectors) * PAGE) as usize);
        Some((frame, Table::init(at, sectors)))
    }
}

/// Why the files are in memory, when they are.
pub enum Mounted {
    Disk,
    /// The jfs partition of an installed arcane.
    Partition,
    /// The image from arcane-boot.
    Image,
    /// An image was given but cannot be used (not jfs, or not where jinxed
    /// can keep it).
    BadImage,
    NoDisk,
    NotJfs,
    BadTable,
    Unreadable,
    /// No memory for its table.
    NoMemory,
}

/// The files of arcane, for jsh and for programs' syscalls. `mount` must have
/// run. Borrows are short: jinxed never switches tasks in the middle of one.
pub fn files() -> &'static mut Files {
    // SAFETY: written by `mount` at boot, before any task exists.
    unsafe { (*addr_of_mut!(VOLUME)).assume_init_mut() }
}

/// Mounts the image `files` (address, length) from arcane-boot, or else
/// the first of `disks` with jfs, or makes a RAM disk with the standard
/// folders; and the disk mounted. The image must lie where jinxed sees it
/// (past the programs' `WINDOW`, and below `limit`, where jinxed's map ends)
/// and inside one region the map marks as the boot image.
pub fn mount(
    frames: &mut FrameAllocator,
    files: Option<(u64, u64)>,
    disks: &[Option<Blk>],
    map: &[MemRegion],
    limit: u64,
) -> (&'static mut Files, Mounted, Option<Blk>) {
    if let Some((base, len)) = files {
        let fits = base >= WINDOW.end
            && base % SECTOR as u64 == 0
            && base.checked_add(len).is_some_and(|end| end <= limit)
            && inside(map, IMAGE, base, len);
        let sectors = (len / SECTOR as u64).min(u32::MAX as u64) as u32;
        let (volume, how) = match fits {
            true => match mount_drive(Drive::Image(Image { base, sectors }), frames) {
                Ok(v) => (v, Mounted::Image),
                Err(_) => (ram(frames), Mounted::BadImage),
            },
            false => (ram(frames), Mounted::BadImage),
        };
        // SAFETY: called once, at boot; VOLUME is never read before this.
        let slot = unsafe { &mut *addr_of_mut!(VOLUME) };
        return (slot.write(volume), how, None);
    }
    // The first disk with jfs, on the whole disk or in its partition;
    // with none, why the first one could not be used. A USB disk is not
    // used in place of a disk inside the PC whose jfs is damaged or cannot
    // be read: a stick someone plugged in does not become arcane's files
    // because arcane's own disk failed.
    let mut first = None;
    let mut found = None;
    let mut damaged = false;
    for &blk in disks.iter().flatten() {
        if damaged && blk.removable() {
            break;
        }
        match try_mount(blk, frames) {
            Ok((v, how)) => {
                blk.keep();
                found = Some((v, how, blk));
                break;
            }
            Err(how) => {
                damaged |= matches!(how, Mounted::Unreadable | Mounted::BadTable | Mounted::NoMemory);
                first.get_or_insert(how);
            }
        }
    }
    let (volume, how, on) = match found {
        Some((v, how, blk)) => (v, how, Some(blk)),
        None => (ram(frames), first.unwrap_or(Mounted::NoDisk), None),
    };
    // The cache only for a disk in use (it may stay empty if memory is short).
    if matches!(how, Mounted::Disk | Mounted::Partition) {
        make_cache(frames);
    }
    // SAFETY: called once, at boot; VOLUME is never read before this.
    let slot = unsafe { &mut *addr_of_mut!(VOLUME) };
    (slot.write(volume), how, on)
}

/// jfs on `blk`, on the whole disk or in its jfs partition; or why not.
fn try_mount(blk: Blk, frames: &mut FrameAllocator) -> Result<(Files, Mounted), Mounted> {
    match mount_drive(Drive::Whole(blk), frames) {
        Ok(v) => Ok((v, Mounted::Disk)),
        Err(Mounted::NotJfs) => {
            let part = partition(blk).ok_or(Mounted::NotJfs)?;
            Ok((mount_drive(part, frames)?, Mounted::Partition))
        }
        Err(how) => Err(how),
    }
}

fn mount_drive(mut drive: Drive, frames: &mut FrameAllocator) -> Result<Files, Mounted> {
    let why = |e| match e {
        Error::NotJfs => Mounted::NotJfs,
        Error::Io => Mounted::Unreadable,
        _ => Mounted::BadTable,
    };
    let sectors = jfs::table_sectors(&mut drive).map_err(why)?;
    Volume::mount(drive, table(frames, sectors).ok_or(Mounted::NoMemory)?).map_err(why)
}

/// The jfs partition the disk's table names, if it has one.
fn partition(blk: Blk) -> Option<Drive> {
    let mut sector0 = [0u8; SECTOR];
    blk.read(0, &mut sector0).ok()?;
    let (start, sectors) = jinxed::mbr::find_jfs(&sector0, blk.sectors(), blk.shift())?;
    Some(Drive::Part { blk, start, sectors })
}

/// Whether `blk` has an arcane as the installer puts it: its two partitions
/// (an update writes both), and a jfs in the second.
pub fn has_arcane(blk: Blk) -> bool {
    let mut s = [0u8; SECTOR];
    arcane_start(blk).is_some_and(|start| blk.read(start, &mut s).is_ok() && s.starts_with(b"jfs "))
}

/// Where the jfs partition of the arcane on `blk` starts (its EFI partition
/// may be of the older size).
pub fn arcane_start(blk: Blk) -> Option<u32> {
    let mut sector0 = [0u8; SECTOR];
    blk.read(0, &mut sector0).ok()?;
    jinxed::mbr::esp_sectors(&sector0, blk.sectors(), blk.shift()).map(|n| jinxed::mbr::ESP_START + n)
}

static TARGET_TAKEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The table of the jfs the installer makes or updates on `sectors`
/// sectors, in memory taken for it. Once per boot: None after
/// that, or when there is no memory for it (and then it can be tried again).
pub fn target_table(sectors: u32) -> Option<&'static mut Table> {
    use core::sync::atomic::Ordering::Relaxed;
    // Only jsh's task installs, so load then store races with no one.
    if TARGET_TAKEN.load(Relaxed) {
        return None;
    }
    // With little memory, a smaller table (for fewer files), down to what
    // every disk had before.
    let mut n = jfs::default_table(sectors);
    let t = loop {
        match new_table(crate::process::frames(), n) {
            None if n > 4096 => n = (n / 2).max(4096),
            t => break t?.1,
        }
    };
    TARGET_TAKEN.store(true, Relaxed);
    Some(t)
}

fn ram(frames: &mut FrameAllocator) -> Files {
    let disk = RamDisk::new(frames).expect("no memory for the RAM disk");
    let table = table(frames, jfs::default_table(disk.sectors())).expect("no memory for the files' table");
    let mut v = Volume::format(Drive::Ram(disk), table).expect("cannot format the RAM disk");
    for f in ["/arcane/home", "/arcane/system", "/arcane/system/programs"] {
        v.make_folder(f).expect("cannot make the RAM disk folders");
    }
    v
}

/// kumi's "check the disk": every file read back from the disk, the
/// unreadable ones named; reported to `out`.
pub fn check(out: &mut impl core::fmt::Write) {
    let mut bad = 0;
    let scan = files().scan(|path| {
        if bad < 10 {
            let _ = writeln!(out, "check: cannot read {}", path);
        }
        bad += 1;
    });
    let _ = match scan {
        Ok(s) if s.unreadable == 0 => {
            writeln!(out, "check: {} files, {} folders, {} KiB read: all readable", s.files, s.folders, s.sectors / 2)
        }
        Ok(s) => writeln!(out, "check: {} files, {} folders: {} cannot be read", s.files, s.folders, s.unreadable),
        Err(Error::Io) => writeln!(out, "check: the file table cannot be read"),
        Err(_) => writeln!(out, "check: the file table is damaged"),
    };
}

/// The disk arcane's files are on, if they are on one.
pub fn arcane_disk() -> Option<Blk> {
    match files().disk() {
        Drive::Whole(d) | Drive::Part { blk: d, .. } => Some(*d),
        _ => None,
    }
}

/// The disk of the files before a sleep, and its file table then.
pub struct Mark {
    blk: Blk,
    table: [u8; 32],
}

/// SHA-256 of the first `sectors` of `blk` from `start` on, as they are on
/// the disk: the jfs superblock and its table. Each change to the files but
/// one in place, which keeps them where they are, changes it.
fn table_sum(blk: &Blk, start: u32, sectors: u32) -> Option<[u8; 32]> {
    let mut sum = jinxed::sha256::Sha256::new();
    let mut buf = [0u8; 8 * SECTOR];
    let mut at = 0;
    while at < sectors {
        let n = (sectors - at).min(8);
        let part = &mut buf[..n as usize * SECTOR];
        blk.read(start.checked_add(at)?, part).ok()?;
        sum.update(part);
        at += n;
    }
    Some(sum.finish())
}

fn on_disk() -> Option<(Blk, u32)> {
    match files().disk() {
        Drive::Whole(b) => Some((*b, 0)),
        Drive::Part { blk, start, .. } => Some((*blk, *start)),
        _ => None,
    }
}

/// Before a sleep, once the files are synced; None if they are on no disk,
/// or it does not read.
pub fn mark() -> Option<Mark> {
    let (blk, start) = on_disk()?;
    let sectors = files().data_start();
    Some(Mark { blk, table: table_sum(&blk, start, sectors)? })
}

/// How long a USB disk may take to be there again.
const BACK_MS: u64 = 10_000;

/// After a sleep, once the disks were looked for again: goes on with the disk
/// of the files if it is there, with the same files. False if not: another
/// PC may have written to it meanwhile, and what is in memory would then
/// destroy that.
pub fn woken(mark: Option<Mark>) -> bool {
    cache().clear();
    let Some((_, start)) = on_disk() else { return true };
    let sectors = files().data_start();
    let end = crate::sched::now_ms() + BACK_MS;
    let found = mark.and_then(|m| loop {
        let like = |b: &Blk| (b.driver(), b.model(), b.sectors(), b.shift()) == (m.blk.driver(), m.blk.model(), m.blk.sectors(), m.blk.shift());
        let usb = crate::usbdisk::disks().map(Blk::Usb);
        let all = crate::block::disks().filter(|b| !matches!(b, Blk::Usb(_))).copied().chain(usb);
        if let Some(b) = all.filter(like).find(|b| table_sum(b, start, sectors) == Some(m.table)) {
            break Some(b);
        }
        if !matches!(m.blk, Blk::Usb(_)) || crate::sched::now_ms() >= end {
            break None;
        }
        crate::arch::irq::wait();
    });
    let drive = files().disk();
    match (found, &mut *drive) {
        (Some(b), Drive::Whole(d) | Drive::Part { blk: d, .. }) => {
            b.keep();
            *d = b;
            true
        }
        _ => {
            *drive = Drive::Gone(drive.sectors());
            false
        }
    }
}
