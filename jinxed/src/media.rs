//! The files that are not on jfs, under `/arcane/usb`: each USB disk jinxed
//! does not keep arcane's own files on, with a FAT16, FAT32 or exFAT file
//! system, is `/arcane/usb/usb0`, then `usb1`, ... in the order they are
//! mounted (a name is never given twice), and so is each of its partitions
//! with a file system jinxed only reads (`Volume::read_only`). Those of the
//! disks inside the PC are there under the disk's name and their number:
//! `sata0p2`. A stick is looked at when something under `/arcane/usb` is
//! (never from the timer), and forgotten when it is taken out; the disks
//! inside, the first time only.

use core::fmt::Write;
use core::mem::MaybeUninit;

use jinxed::ext4::{self, Ext4};
use jinxed::fat::{self, Exfat, Fat};
use jinxed::fs::{self, Mounted, MEDIA};
use jinxed::memory::PAGE;
use jinxed::parts;

use crate::block::Blk;
use crate::process::frames;
use crate::xhci::{self, UsbDisk, MAX_DISKS};

/// What one look at a stick may cost (polls of about 0.1 ms, about 5 s):
/// a stick that answers slowly, or a file system made to be walked for
/// long, cannot stop arcane for more. Past it, the look fails.
const BUDGET: u64 = 50_000;

/// A disk, or a partition of it, as file systems see it, and when the look
/// at it began.
#[derive(Clone, Copy)]
struct Part {
    disk: Blk,
    start: u32,
    sectors: u32,
    since: u64,
}

impl Part {
    /// Where on the disk the `len` bytes from sector `lba` on are; Err once
    /// this look cost too much.
    fn at(&self, lba: u32, len: usize) -> Result<u32, ()> {
        let inside = lba as u64 + (len / fat::SECTOR) as u64 <= self.sectors as u64;
        if !inside || xhci::polls().wrapping_sub(self.since) > BUDGET { Err(()) } else { Ok(self.start + lba) }
    }
}

impl fat::Sectors for Part {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks_mut(xhci::MANY).enumerate() {
            let lba = self.at(lba + (i * (xhci::MANY / fat::SECTOR)) as u32, part.len())?;
            self.disk.read(lba, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks(xhci::MANY).enumerate() {
            let lba = self.at(lba + (i * (xhci::MANY / fat::SECTOR)) as u32, part.len())?;
            self.disk.write(lba, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn renew(&mut self) {
        self.since = xhci::polls();
    }

    fn count(&self) -> u32 {
        self.sectors
    }
}

/// Frames a volume keeps while it is mounted.
struct Memory {
    at: u64,
    bytes: usize,
}

impl Memory {
    fn take(bytes: usize) -> Option<Memory> {
        let at = frames().alloc_contiguous((bytes as u64).div_ceil(PAGE))?;
        // SAFETY: fresh, identity-mapped frames, used only through this.
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, bytes) };
        Some(Memory { at, bytes })
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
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

/// A file system jinxed knows.
#[allow(clippy::large_enum_variant)]
enum Volume {
    Fat(Fat<Part>),
    Exfat(Exfat<Part>),
    Ext4(Ext4<Part, Memory>),
}

/// `$do` on the file system in `$v`, whichever it is.
macro_rules! on {
    ($v:expr, $f:ident => $do:expr) => {
        match $v {
            Volume::Fat($f) => $do,
            Volume::Exfat($f) => $do,
            Volume::Ext4($f) => $do,
        }
    };
}

impl Volume {
    /// What sticks come with, on the whole of `disk` or in the first
    /// partition that has it.
    fn stick(disk: Part) -> Result<Volume, fat::Error> {
        match Fat::mount(disk) {
            Ok(f) => Ok(Volume::Fat(f)),
            Err((disk, fat::Error::NotFat)) => Exfat::mount(disk).map(Volume::Exfat).map_err(|(_, e)| e),
            Err((_, e)) => Err(e),
        }
    }

    /// What other systems keep on their disks, in `part` itself; jinxed only
    /// reads it.
    fn read_only(part: Part) -> Result<Volume, ext4::Why> {
        Ext4::mount(part, Memory::take).map(Volume::Ext4)
    }

    fn kind(&self) -> &'static str {
        match self {
            Volume::Fat(f) if f.kind() == fat::Kind::Fat32 => "FAT32",
            Volume::Fat(_) => "FAT16",
            Volume::Exfat(_) => "exFAT",
            Volume::Ext4(f) => f.kind(),
        }
    }

    fn disk(&self) -> &Blk {
        &on!(self, f => f.disk()).disk
    }
}

/// Tries to mount a stick that failed to read: it may still be waking up.
const TRIES: u8 = 3;

/// What is known of a USB disk's place.
enum Look {
    Empty,
    /// Looked at: what jinxed knows on it is mounted (nothing, for the disk
    /// arcane's files are on, or one arcane was put on), or it is still
    /// unreadable after `TRIES`.
    Done(UsbDisk),
    /// Unreadable so far: tried that many times.
    Again(UsbDisk, u8),
}

/// Volumes mounted at once; more are not looked at.
const MAX: usize = 16;

static mut LOOKS: [Look; MAX_DISKS] = [const { Look::Empty }; MAX_DISKS];
/// Empty from `init` on (a `None` is not all zeros, and would take room in
/// jinxed's file).
static mut VOLUMES: [MaybeUninit<Option<(Volume, Name)>>; MAX] = [const { MaybeUninit::uninit() }; MAX];
/// The number of the next stick mounted: a name is never given again, so
/// a file opened on a stick taken out is never found on the next one.
static mut NEXT: u32 = 0;
/// The disks inside the PC were looked at.
static mut INSIDE: bool = false;

fn volumes() -> &'static mut [Option<(Volume, Name)>; MAX] {
    // SAFETY: jinxed runs one thing at a time, and the timer never comes here;
    // `init` ran before what calls this could be called.
    unsafe { &mut *core::ptr::addr_of_mut!(VOLUMES).cast() }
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
        write!(f, "{}: {}", if self.0.removable() { "usb" } else { "disk" }, self.0.name())?;
        if self.1 > 0 { write!(f, " partition {}", self.1) } else { Ok(()) }
    }
}

/// Gives `v`, found at `place`, its name.
fn add(v: Volume, place: Place) {
    let Some(free) = volumes().iter_mut().find(|v| v.is_none()) else { return };
    let name = match (&place.0, place.1) {
        (Blk::Usb(d), _) => {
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

/// Mounts what jinxed knows on `disk`; Err when some of it could not be read.
fn open(disk: Blk) -> Result<(), ()> {
    let whole = Part { disk, start: 0, sectors: disk.sectors(), since: xhci::polls() };
    let mut failed = false;
    if disk.removable() {
        match Volume::stick(whole) {
            Ok(v) => add(v, Place(disk, 0)),
            Err(e) => failed = e == fat::Error::Io,
        }
    }
    let mut look = |part: Part, n: u32| {
        match Volume::read_only(part) {
            Ok(v) => {
                add(v, Place(disk, n));
                return true;
            }
            Err(ext4::Why::Io) => failed = true,
            Err(ext4::Why::Refused(why)) => {
                let _ = writeln!(crate::serial::Serial, "{} is ext4, not opened: {}", Place(disk, n), why);
            }
            Err(ext4::Why::NotExt4) => {}
        }
        false
    };
    if !look(whole, 0) {
        let r = parts::each(&mut { whole }, &mut |p| {
            look(Part { start: p.start, sectors: p.sectors, ..whole }, p.number);
            true
        });
        failed |= r.is_err();
    }
    if failed { Err(()) } else { Ok(()) }
}

/// Matches what is mounted to the USB disks plugged in now.
fn refresh() {
    // SAFETY: as `volumes`.
    let (looks, inside) = unsafe { (&mut *core::ptr::addr_of_mut!(LOOKS), &mut *core::ptr::addr_of_mut!(INSIDE)) };
    if !*inside {
        *inside = true;
        for disk in crate::block::targets().iter().flatten().filter(|d| !d.removable()) {
            let _ = open(*disk);
        }
    }
    let arcane = crate::disk::usb_disk();
    for (i, look) in looks.iter_mut().enumerate() {
        let now = xhci::disks().find(|d| d.index() == i);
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
            _ => 0,
        };
        let on = |v: &Volume| matches!(v.disk(), Blk::Usb(d) if d.index() == i);
        for v in volumes().iter_mut().filter(|v| v.as_ref().is_some_and(|(v, _)| on(v))) {
            *v = None;
        }
        *look = match now {
            None => Look::Empty,
            Some(d) if arcane.is_some_and(|j| j.same(&d)) => Look::Done(d),
            Some(d) => {
                let r = open(Blk::Usb(d));
                // Not again what is already there.
                let nothing = !volumes().iter().flatten().any(|(v, _)| on(v));
                if r.is_err() && nothing && tried + 1 < TRIES { Look::Again(d, tried + 1) } else { Look::Done(d) }
            }
        };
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
fn volume(rest: &str) -> Result<(&'static mut Volume, &str), jfs::Error> {
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    refresh();
    let (v, _) = volumes().iter_mut().flatten().find(|(_, n)| n.as_str() == name).ok_or(jfs::Error::NotFound)?;
    on!(&mut *v, f => f.disk_mut().since = xhci::polls());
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
        fat::Error::ReadOnly => jfs::Error::Protected,
        _ => jfs::Error::Io,
    }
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
    Some(volume(rest).and_then(|(f, inner)| {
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
    Some(volume(rest).and_then(|(f, inner)| on!(f, f => f.list(inner, out)).map_err(error)))
}

fn read(path: &str, offset: u32, buf: &mut [u8]) -> Option<Result<usize, jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Err(jfs::Error::IsAFolder));
    }
    Some(volume(rest).and_then(|(f, inner)| on!(f, f => f.read(inner, offset, buf)).map_err(error)))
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
    let (f, _) = volume(name)?;
    let t = crate::rtc::now();
    let now = fat::date_time(t.year as u32, t.month as u32, t.day as u32, t.hour as u32, t.minute as u32, t.second as u32);
    let r = on!(&mut *f, f => {
        f.set_time(now);
        f.change(c)
    })
    .map_err(error);
    // Out of the stick's cache, so that it can be taken out after. Err if
    // it is gone or stuck: `move` must not delete the first one then.
    r.and(f.disk().flush().map_err(|_| jfs::Error::Io))
}

static MOUNTED: Mounted = Mounted { info, list, read, more, change };

pub fn init() {
    // SAFETY: at boot, before anything else here.
    for v in unsafe { &mut *core::ptr::addr_of_mut!(VOLUMES) } {
        v.write(None);
    }
    fs::set_mounted(&MOUNTED);
}
