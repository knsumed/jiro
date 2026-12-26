//! The files that are not on jfs, under `/arcane/usb`: each USB stick and SD
//! card jinxed does not keep arcane's own files on, or each of its partitions,
//! with a FAT16, FAT32 or exFAT file system, or one jinxed only reads (ext2 to
//! 4, NTFS), is `/arcane/usb/usb0`, then `usb1`, ... in the order they are
//! mounted (a name is never given twice). On the disks inside the PC only
//! what jinxed never writes to is taken, under the disk's name and the
//! partition's number: `sata0p2`. A stick is looked at when something under
//! `/arcane/usb` is (never from the timer), and forgotten when it is taken
//! out; the disks inside, the first time only. What other systems keep closed
//! to others on those, programs do not get (`closed`), and nothing of NTFS but
//! arcane's own programs; jsh does.

use core::fmt::Write;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jinxed::ext4::{Ext4, Why};
use jinxed::fat::{self, Exfat, Fat};
use jinxed::fs::{self, Mounted, MEDIA};
use jinxed::memory::PAGE;
use jinxed::ntfs::{self, Ntfs};
use jinxed::parts;
use jinxed::volume::{self, Kind};

use crate::block::{self, Blk};
use crate::process::frames;
use crate::{sdhci, usbdisk};

/// Sticks and cards there may be at once.
const MAX_DISKS: usize = usbdisk::MAX_DISKS + sdhci::MAX_SLOTS;
/// Most bytes read or written at once.
const MANY: usize = usbdisk::MANY;

/// How long one look may wait for a disk (µs, 5 s): one that answers
/// slowly, or a file system made to be walked for long, cannot stop arcane
/// for more (but for the read then going on, which has its own limit).
/// Past it, the look fails.
const BUDGET: u64 = 5_000_000;

/// What jinxed waited for disks so far, in µs.
fn waited() -> u64 {
    usbdisk::polls() * 100 + block::WAITED.load(Relaxed)
}

/// A disk, or a partition of it, as file systems see it, and when the look
/// at it began.
#[derive(Clone, Copy)]
struct Part {
    disk: Blk,
    start: u64,
    sectors: u64,
    since: u64,
}

impl Part {
    /// Where on the disk the `len` bytes from sector `lba` on are; Err once
    /// this look cost too much.
    fn at(&self, lba: u64, len: usize) -> Result<u64, ()> {
        let inside = lba.checked_add((len / fat::SECTOR) as u64).is_some_and(|end| end <= self.sectors);
        if !inside || waited() - self.since > BUDGET { Err(()) } else { Ok(self.start + lba) }
    }
}

impl fat::Sectors for Part {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks_mut(MANY).enumerate() {
            let lba = self.at(lba + (i * (MANY / fat::SECTOR)) as u64, part.len())?;
            self.disk.read(lba, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks(MANY).enumerate() {
            let lba = self.at(lba + (i * (MANY / fat::SECTOR)) as u64, part.len())?;
            self.disk.write(lba, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn renew(&mut self) {
        self.since = waited();
    }

    fn count(&self) -> u64 {
        self.sectors
    }

    fn shift(&self) -> u8 {
        self.disk.shift()
    }
}

/// Frames a volume keeps while it is mounted.
struct Memory {
    at: u64,
    bytes: usize,
}

/// Bytes all volumes may keep, and those they do: disks made with large
/// journals cannot take arcane's memory.
const MEMORY: usize = 64 << 20;
static HELD: AtomicUsize = AtomicUsize::new(0);

impl Memory {
    fn take(bytes: usize) -> Option<Memory> {
        if bytes > MEMORY - HELD.load(Relaxed) {
            return None;
        }
        let at = frames().alloc_contiguous((bytes as u64).div_ceil(PAGE))?;
        HELD.fetch_add(bytes, Relaxed);
        // SAFETY: fresh, identity-mapped frames, used only through this.
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, bytes) };
        Some(Memory { at, bytes })
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        HELD.fetch_sub(self.bytes, Relaxed);
        frames().free_contiguous(self.at, (self.bytes as u64).div_ceil(PAGE));
    }
}

impl AsRef<[u8]> for Memory {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: as in `take`.
        unsafe { core::slice::from_raw_parts(self.at as *const u8, self.bytes) }
    }
}

impl AsMut<[u8]> for Memory {
    fn as_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `take`.
        unsafe { core::slice::from_raw_parts_mut(self.at as *mut u8, self.bytes) }
    }
}

/// A volume encrypted by BitLocker: one file is there, which says so.
struct Locked(Part);

struct Entry {
    folder: bool,
    size: u32,
}

impl Locked {
    const FILE: &'static str = "locked-by-BitLocker.txt";
    const TEXT: &'static str = "This disk is encrypted by BitLocker: arcane cannot read what is on it.\n\
        To use it here, turn BitLocker off for it on the Windows PC it comes from.\n";

    fn find(&self, path: &str) -> Result<Entry, fat::Error> {
        match path.trim_matches('/') {
            "" => Ok(Entry { folder: true, size: 0 }),
            p if p.eq_ignore_ascii_case(Self::FILE) => Ok(Entry { folder: false, size: Self::TEXT.len() as u32 }),
            _ => Err(fat::Error::NotFound),
        }
    }

    fn list(&self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), fat::Error> {
        if !self.find(path)?.folder {
            return Err(fat::Error::NotAFolder);
        }
        f(Self::FILE, false);
        Ok(())
    }

    fn read(&self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, fat::Error> {
        if self.find(path)?.folder {
            return Err(fat::Error::IsAFolder);
        }
        let rest = Self::TEXT.as_bytes().get(offset as usize..).unwrap_or(&[]);
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }

    fn disk(&self) -> &Part {
        &self.0
    }

    fn disk_mut(&mut self) -> &mut Part {
        &mut self.0
    }
}

/// A file system jinxed knows.
#[allow(clippy::large_enum_variant)]
enum Volume {
    Fat(Fat<Part>),
    Exfat(Exfat<Part>),
    Ext4(Ext4<Part, Memory>),
    /// With the memory it uses.
    Ntfs { v: Ntfs<'static, Part>, _memory: Memory },
    Locked(Locked),
}

/// `$do` on the file system in `$v`, whichever it is.
macro_rules! on {
    ($v:expr, $f:ident => $do:expr) => {
        match $v {
            Volume::Fat($f) => $do,
            Volume::Exfat($f) => $do,
            Volume::Ext4($f) => $do,
            Volume::Ntfs { v: $f, .. } => $do,
            Volume::Locked($f) => $do,
        }
    };
}

impl Volume {
    /// The file system in `part` itself. FAT and exFAT only on sticks and
    /// cards: jinxed writes to those. `files`: the table says so.
    fn mount(part: Part, files: bool) -> Result<Volume, Why> {
        let mut s = [0; fat::SECTOR];
        fat::Sectors::read(&mut { part }, 0, &mut s).map_err(|_| Why::Io)?;
        let removable = part.disk.removable();
        let found = match volume::kind(&s, part.sectors).filter(|_| files) {
            Some(Kind::Fat) if removable => Fat::mount(part).map(Volume::Fat).map_err(|(_, e)| e),
            Some(Kind::Exfat) if removable => Exfat::mount(part).map(Volume::Exfat).map_err(|(_, e)| e),
            Some(Kind::Ntfs) => {
                // Too little memory now: tried again, as what does not read.
                let memory = Memory::take(size_of::<ntfs::Memory>()).ok_or(Why::Io)?;
                // SAFETY: zeros are a `ntfs::Memory`, in frames only this
                // volume has, and which go when it does.
                let m = unsafe { &mut *(memory.at as *mut ntfs::Memory) };
                Ntfs::mount(part, m).map(|v| Volume::Ntfs { v, _memory: memory })
            }
            Some(Kind::BitLocker) => Ok(Volume::Locked(Locked(part))),
            _ => return Ext4::mount(part, Memory::take).map(Volume::Ext4),
        };
        found.map_err(|e| if e == fat::Error::Io { Why::Io } else { Why::NotExt4 })
    }

    fn kind(&self) -> &'static str {
        match self {
            Volume::Fat(f) if f.kind() == fat::Kind::Fat32 => "FAT32",
            Volume::Fat(_) => "FAT16",
            Volume::Exfat(_) => "exFAT",
            Volume::Ext4(f) => f.kind(),
            Volume::Ntfs { .. } => "NTFS",
            Volume::Locked(_) => "locked by BitLocker",
        }
    }

    fn part(&self) -> &Part {
        on!(self, f => f.disk())
    }

    fn disk(&self) -> &Blk {
        &self.part().disk
    }
}

/// Looks at a disk that failed to read: it may still be waking up.
const TRIES: u8 = 3;

/// What is known of the place of a stick or card.
enum Look {
    Empty,
    /// Looked at: what jinxed knows on it is mounted (nothing, for the disk
    /// arcane's files are on, or one arcane was put on), but for what is
    /// still unreadable after `TRIES`.
    Done(Blk),
    /// Some of it is unreadable so far: tried that many times.
    Again(Blk, u8),
}

/// Volumes mounted from one disk; more are not looked at.
const PER_DISK: usize = 16;
/// Volumes mounted at once: no disk takes another's place.
fn most() -> usize {
    let inside = block::targets().iter().flatten().filter(|d| !d.removable()).count();
    PER_DISK * (MAX_DISKS + inside)
}

static mut LOOKS: [Look; MAX_DISKS] = [const { Look::Empty }; MAX_DISKS];
/// `most` of them from `init` on, in frames of their own: there is little room
/// for them in jinxed.
static mut VOLUMES: &mut [Option<(Volume, Name)>] = &mut [];
/// The number of the next stick mounted: a name is never given again, so
/// a file opened on a stick taken out is never found on the next one.
static mut NEXT: u32 = 0;
/// Times each disk of `block::targets` inside the PC may still be looked at.
static mut INSIDE: [u8; block::MAX] = [TRIES; block::MAX];

fn volumes() -> &'static mut [Option<(Volume, Name)>] {
    // SAFETY: jinxed runs one thing at a time, and the timer never comes here.
    unsafe { &mut *core::ptr::addr_of_mut!(VOLUMES) }
}

/// `usb<n>`, or `sata0p<n>`.
#[derive(Clone, Copy)]
struct Name([u8; 16], usize);

impl Name {
    fn new(text: core::fmt::Arguments) -> Name {
        let mut n = Name([0; 16], 0);
        let _ = n.write_fmt(text);
        n
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0[..self.1]).unwrap_or("usb")
    }
}

/// The place of a stick or card.
fn place(disk: &Blk) -> usize {
    match disk {
        Blk::Usb(d) => d.index(),
        Blk::Sd(d) => usbdisk::MAX_DISKS + d.index(),
        _ => 0,
    }
}

/// The sticks and cards there now, each with its place.
pub fn plugged() -> impl Iterator<Item = (usize, Blk)> {
    let cards = sdhci::disks().filter(|d| !d.emmc()).map(Blk::Sd);
    usbdisk::disks().map(Blk::Usb).chain(cards).map(|d| (place(&d), d))
}

/// The stick or card in place `i` now.
fn now(i: usize) -> Option<Blk> {
    plugged().find(|(at, _)| *at == i).map(|(_, d)| d)
}

impl Write for Name {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let to = self.0.get_mut(self.1..self.1 + s.len()).ok_or(core::fmt::Error)?;
        to.copy_from_slice(s.as_bytes());
        self.1 += s.len();
        Ok(())
    }
}

/// Partition `.1` of a disk, or (0) the whole of it, for the log.
struct Place(Blk, u32);

impl core::fmt::Display for Place {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let kind = match self.0 {
            Blk::Usb(_) => "usb",
            d if d.removable() => "card",
            _ => "disk",
        };
        write!(f, "{kind}: {}", self.0.name())?;
        if self.1 > 0 { write!(f, " partition {}", self.1) } else { Ok(()) }
    }
}

/// Keeps `v`, found at `place`, in `free`, under its name.
fn add(free: &mut Option<(Volume, Name)>, v: Volume, place: Place) {
    let name = match (&place.0, place.1) {
        (d, _) if d.removable() => {
            d.keep();
            // SAFETY: as `volumes`.
            let n = unsafe { NEXT };
            unsafe { NEXT = n.wrapping_add(1) };
            Name::new(format_args!("usb{n}"))
        }
        (d, 0) => Name::new(format_args!("{}", d.name())),
        (d, n) => Name::new(format_args!("{}p{n}", d.name())),
    };
    let how = if matches!(v, Volume::Fat(_) | Volume::Exfat(_)) { "" } else { " (read only)" };
    let _ = writeln!(crate::serial::Serial, "{place} is {}, in {}/{}{}", v.kind(), MEDIA, name.as_str(), how);
    *free = Some((v, name));
}

/// Mounts what jinxed knows on `disk` and is not mounted yet; Err when some
/// of it could not be read. That was tried `tried` times before: each time
/// goes past one more place that cannot be read, no further, as a broken
/// disk may take long for each.
fn open(disk: Blk, tried: u8) -> Result<(), ()> {
    let volumes = volumes();
    let whole = Part { disk, start: 0, sectors: disk.sectors(), since: waited() };
    let mut failed = 0;
    let mut unread = |n: u32| {
        let next = if tried + 1 < TRIES { ", tried again at the next look" } else { "" };
        let _ = writeln!(crate::serial::Serial, "{} could not be read{next}", Place(disk, n));
        failed += 1;
        if failed > tried { Err(()) } else { Ok(()) }
    };
    // Mounts `part`; whether there is a file system in it.
    let mut look = |part: Part, n: u32, files: bool| {
        let place = Place(disk, n);
        let mut mounted = 0;
        for (v, _) in volumes.iter().flatten().filter(|(v, _)| v.disk().same(&disk)) {
            let there = v.part();
            if there.start == part.start {
                return Ok(true);
            }
            // Only a table made to mislead has these.
            if part.start < there.start + there.sectors && there.start < part.start + part.sectors {
                return Ok(false);
            }
            mounted += 1;
        }
        match Volume::mount(Part { since: waited(), ..part }, files) {
            Ok(v) => match volumes.iter_mut().find(|v| v.is_none()) {
                Some(free) if mounted < PER_DISK => add(free, v, place),
                _ => {
                    let _ = writeln!(crate::serial::Serial, "{place} is {}, not opened: {PER_DISK} of its disk are", v.kind());
                }
            },
            Err(Why::Io) => {
                unread(n)?;
                return Ok(false);
            }
            Err(Why::Refused(why)) => {
                let _ = writeln!(crate::serial::Serial, "{place} is ext4, not opened: {why}");
            }
            Err(Why::NotExt4) => return Ok(false),
        }
        Ok(true)
    };
    if !look(whole, 0, true)? {
        // All of the table first: mounting takes its own time.
        let (mut found, mut n) = ([(0, 0, 0, false); parts::MOST], 0);
        let table = Part { since: waited(), ..whole };
        let read = parts::each(&mut { table }, &mut |p| {
            found[n] = (p.number, p.start, p.sectors, volume::holds_files(p.kind));
            n += 1;
            n < found.len()
        });
        for (i, &(n, start, sectors, files)) in found[..n].iter().enumerate() {
            // One place under many names is looked at once.
            if found[..i].iter().any(|e| start < e.1 + e.2 && e.1 < start + sectors) {
                continue;
            }
            look(Part { start, sectors, ..whole }, n, files)?;
        }
        if read.is_err() {
            unread(0)?;
        }
    }
    if failed > 0 { Err(()) } else { Ok(()) }
}

/// Matches what is mounted to the sticks and cards there now.
fn refresh() {
    sdhci::refresh();
    // SAFETY: as `volumes`.
    let (looks, inside) = unsafe { (&mut *core::ptr::addr_of_mut!(LOOKS), &mut *core::ptr::addr_of_mut!(INSIDE)) };
    for (disk, left) in block::targets().iter().flatten().zip(inside).filter(|(d, left)| !d.removable() && **left > 0) {
        *left = if open(*disk, TRIES - *left).is_ok() { 0 } else { *left - 1 };
    }
    let arcane = crate::disk::arcane_disk();
    for (i, look) in looks.iter_mut().enumerate() {
        let now = now(i);
        let same = match (&*look, &now) {
            (Look::Done(old), Some(d)) => old.same(d),
            (Look::Again(old, n), Some(d)) => old.same(d) && *n >= TRIES,
            (Look::Empty, None) => true,
            _ => false,
        };
        if same {
            continue;
        }
        let tried = match &*look {
            Look::Again(old, n) if now.is_some_and(|d| old.same(&d)) => *n,
            _ => {
                let on = |v: &Volume| v.disk().removable() && place(v.disk()) == i;
                for v in volumes().iter_mut().filter(|v| v.as_ref().is_some_and(|(v, _)| on(v))) {
                    *v = None;
                }
                0
            }
        };
        *look = match now {
            None => Look::Empty,
            Some(d) if arcane.is_some_and(|j| j.same(&d)) => Look::Done(d),
            Some(d) => {
                if open(d, tried).is_err() && tried + 1 < TRIES { Look::Again(d, tried + 1) } else { Look::Done(d) }
            }
        };
    }
}

/// Calls `f` with the name in `/arcane/usb` of each volume mounted now, and
/// its file system (it does not look for new ones).
pub fn mounted(mut f: impl FnMut(&str, &'static str)) {
    for (v, name) in volumes().iter().flatten() {
        let kind = match v {
            Volume::Fat(_) => "vfat",
            Volume::Exfat(_) => "exfat",
            Volume::Ext4(_) => "ext4",
            Volume::Ntfs { .. } => "ntfs3",
            Volume::Locked(_) => continue,
        };
        f(name.as_str(), kind);
    }
}

/// Now, as FAT writes it.
fn now_stamp() -> (u16, u16) {
    let t = crate::rtc::now();
    fat::date_time(t.year as u32, t.month as u32, t.day as u32, t.hour as u32, t.minute as u32, t.second as u32)
}

/// Writes `data` as file `name` on the stick arcane started from, if that is
/// not a volume like others (`refresh` opens none that starts a system): a FAT
/// partition with jinxed on it. None if there is none.
pub fn write_on_start_stick(name: &str, data: &[u8]) -> Option<Result<(), jfs::Error>> {
    let arcane = crate::disk::arcane_disk();
    for (_, disk) in plugged().filter(|(_, d)| !arcane.is_some_and(|a| a.same(d))) {
        let whole = Part { disk, start: 0, sectors: disk.sectors(), since: waited() };
        let (mut found, mut n) = ([(0, 0); parts::MOST], 0);
        let _ = parts::each(&mut { whole }, &mut |p| {
            if !volume::holds_files(p.kind) {
                found[n] = (p.start, p.sectors);
                n += 1;
            }
            n < found.len()
        });
        for &(start, sectors) in &found[..n] {
            let Ok(mut fat) = Fat::mount(Part { start, sectors, ..whole }) else { continue };
            if fat.find("ARCANE/JINXED.BIN").is_ok() {
                fat.disk_mut().since = waited();
                fat.set_time(now_stamp());
                let r = fat.change(fat::Change::Write(name, data)).map_err(error);
                // Out of the stick's cache: it is taken out next.
                return Some(r.and(disk.flush().map_err(|_| jfs::Error::Io)));
            }
        }
    }
    None
}

/// Before a sleep: what sticks and cards hold back is written out. False if
/// one did not.
pub fn flush() -> bool {
    plugged().all(|(_, d)| d.flush().is_ok())
}

/// After a sleep: what was mounted is not trusted any more, as a disk may
/// have been in another PC meanwhile. A stick is mounted under a new name, as
/// one plugged in now.
pub fn forget_all() {
    volumes().iter_mut().for_each(|v| *v = None);
    // SAFETY: as `volumes`.
    unsafe {
        LOOKS = [const { Look::Empty }; MAX_DISKS];
        INSIDE = [TRIES; block::MAX];
    }
}

/// Forgets what was on `disk`: arcane is being put on it.
pub fn forget(disk: &Blk) {
    for v in volumes().iter_mut().filter(|v| v.as_ref().is_some_and(|(v, _)| v.disk().same(disk))) {
        *v = None;
    }
}

/// The volume named at the start of `rest` ("usb0/..."), and what follows;
/// its look begins now.
fn named(rest: &str) -> Result<(&'static mut Volume, &str), jfs::Error> {
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    refresh();
    let (v, _) = volumes().iter_mut().flatten().find(|(_, n)| n.as_str() == name).ok_or(jfs::Error::NotFound)?;
    on!(&mut *v, f => f.disk_mut().since = waited());
    Ok((v, inner))
}

/// What is under `/arcane/usb` in `path`: None if it is not there, "" for
/// `/arcane/usb` itself.
fn under(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(MEDIA)?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix('/')
}

fn error(e: fat::Error) -> jfs::Error {
    match e {
        fat::Error::NotFound => jfs::Error::NotFound,
        fat::Error::NotAFolder => jfs::Error::NotAFolder,
        fat::Error::IsAFolder => jfs::Error::IsAFolder,
        fat::Error::Exists => jfs::Error::Exists,
        fat::Error::NotEmpty => jfs::Error::NotEmpty,
        fat::Error::Full => jfs::Error::DiskFull,
        fat::Error::BadName => jfs::Error::BadName,
        fat::Error::IntoItself => jfs::Error::IntoItself,
        _ => jfs::Error::Io,
    }
}

/// Whether programs may not have `path`: on a disk inside the PC, where it
/// is another system's, and that system does not let everyone read it.
pub fn closed(path: &str) -> bool {
    match under(path).filter(|rest| !rest.is_empty()).map(named) {
        Some(Ok((Volume::Ext4(f), inner))) if !f.disk().disk.removable() => {
            !matches!(f.open_to_all(inner), Ok(true) | Err(fat::Error::NotFound | fat::Error::NotAFolder))
        }
        _ => windows(path) && !crate::sched::trusted(),
    }
}

/// Is `path` in Windows' own partition, on a disk inside the PC? What it
/// keeps to one user is not read here: only arcane's own programs have it.
pub fn windows(path: &str) -> bool {
    matches!(under(path).filter(|rest| !rest.is_empty()).map(named), Some(Ok((Volume::Ntfs { v, .. }, _))) if !v.disk().disk.removable())
}

fn info(path: &str) -> Option<Result<jfs::Info, jfs::Error>> {
    // `/arcane` is about to be listed: sticks are looked at first, so that
    // what that logs comes before the list.
    if path == jfs::parent(MEDIA) {
        refresh();
    }
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Ok(jfs::Info { kind: jfs::Kind::Folder, size: 0 }));
    }
    Some(named(rest).and_then(|(f, inner)| {
        let (folder, size) = on!(f, f => f.find(inner).map(|e| (e.folder, e.size))).map_err(error)?;
        let kind = if folder { jfs::Kind::Folder } else { jfs::Kind::File };
        Ok(jfs::Info { kind, size })
    }))
}

fn list(path: &str, out: &mut dyn FnMut(&str, bool)) -> Option<Result<(), jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        refresh();
        for (_, name) in volumes().iter().flatten() {
            out(name.as_str(), true);
        }
        return Some(Ok(()));
    }
    Some(named(rest).and_then(|(f, inner)| on!(f, f => f.list(inner, out)).map_err(error)))
}

fn read(path: &str, offset: u32, buf: &mut [u8]) -> Option<Result<usize, jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Err(jfs::Error::IsAFolder));
    }
    Some(named(rest).and_then(|(f, inner)| on!(f, f => f.read(inner, offset, buf)).map_err(error)))
}

/// `usb` in `/arcane`, while there is something in it.
fn more(folder: &str, out: &mut dyn FnMut(&str)) {
    if folder != jfs::parent(MEDIA) {
        return;
    }
    refresh();
    if volumes().iter().any(|v| v.is_some()) {
        out(jfs::name(MEDIA));
    }
}

/// The path on its stick of `path`, which must be inside one of them (not
/// `/arcane/usb`, nor a stick's own folder): the stick's name, and the path.
fn inside(path: &str) -> Result<(&str, &str), jfs::Error> {
    let rest = under(path).ok_or(jfs::Error::Protected)?;
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    if name.is_empty() || inner.trim_matches('/').is_empty() {
        return Err(jfs::Error::Protected);
    }
    Ok((name, inner))
}

fn change(c: fat::Change) -> Option<Result<(), jfs::Error>> {
    under(c.path())?;
    Some(apply(c))
}

fn apply(c: fat::Change) -> Result<(), jfs::Error> {
    use fat::Change::*;
    let (name, inner) = inside(c.path())?;
    let c = match c {
        Write(_, d) => Write(inner, d),
        Append(_, d) => Append(inner, d),
        Put(_, at, d) => Put(inner, at, d),
        Folder(_) => Folder(inner),
        Delete(_) => Delete(inner),
        Rename(_, to) => {
            // On the same stick only.
            let (other, to) = inside(to)?;
            if other != name {
                return Err(jfs::Error::Protected);
            }
            Rename(inner, to)
        }
    };
    write_to(named(name)?.0, c)
}

/// On its own: its many buffers must not be on the stack while `named`
/// opens a stick.
#[inline(never)]
fn write_to(f: &mut Volume, c: fat::Change) -> Result<(), jfs::Error> {
    let now = now_stamp();
    let r = match f {
        Volume::Fat(f) => {
            f.set_time(now);
            f.change(c)
        }
        Volume::Exfat(f) => {
            f.set_time(now);
            f.change(c)
        }
        _ => return Err(jfs::Error::Protected),
    }
    .map_err(error);
    // Out of the stick's cache, so that it can be taken out after. Err if
    // it is gone or stuck: `move` must not delete the first one then.
    r.and(f.disk().flush().map_err(|_| jfs::Error::Io))
}

static MOUNTED: Mounted = Mounted { info, list, read, more, change };

pub fn init() {
    let n = most();
    let bytes = (size_of::<Option<(Volume, Name)>>() * n) as u64;
    let Some(at) = frames().alloc_contiguous(bytes.div_ceil(PAGE)) else { return };
    // SAFETY: at boot, before anything else here; fresh, identity-mapped
    // frames, never given back.
    let all = unsafe { core::slice::from_raw_parts_mut(at as *mut MaybeUninit<Option<(Volume, Name)>>, n) };
    for v in all.iter_mut() {
        v.write(None);
    }
    // SAFETY: as above; each was just written.
    unsafe { VOLUMES = &mut *(all as *mut [_] as *mut _) };
    fs::set_mounted(&MOUNTED);
}
