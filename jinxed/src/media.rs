//! The files of other disks, under `/arcane/usb`: each file system jinxed
//! reads on a USB disk jinxed does not keep arcane's own files on (FAT16,
//! FAT32, exFAT, NTFS; on the whole disk or in a partition) is
//! `/arcane/usb/usb0`, then `usb1`, ... in the order they are mounted (a name
//! is never given twice). On the disks inside the PC only what jinxed never
//! writes to is taken, NTFS, as `/arcane/usb/sata0p2`: the disk, and the
//! partition. A disk is looked at when something under `/arcane/usb` is
//! (never from the timer), and forgotten when it is taken out.

use core::fmt::Write;
use core::mem::MaybeUninit;

use jinxed::fat::{self, Error, Exfat, Fat, Sectors, SECTOR};
use jinxed::fs::{self, Mounted, MEDIA};
use jinxed::memory::PAGE;
use jinxed::ntfs::{self, Ntfs};
use jinxed::volume::{self, Kind, Part, Type};

use crate::arch::pit;
use crate::block::{self, Blk};
use crate::xhci;

/// What one look at a stick may cost (polls of about 0.1 ms, about 5 s):
/// a stick that answers slowly, or a file system made to be walked for
/// long, cannot stop arcane for more. Past it, the look fails.
const BUDGET: u64 = 50_000;
/// The same for a disk inside the PC, in ms: one with a head to move takes
/// 10 or so to find a thing.
const LOOK_MS: u64 = 5000;

/// A disk or a part of it, as a file system sees it.
struct Area {
    disk: Blk,
    start: u32,
    sectors: u32,
    /// When this look at it began (`now`).
    began: u64,
}

impl Area {
    fn new(disk: Blk, start: u32, sectors: u32) -> Area {
        let mut a = Area { disk, start, sectors, began: 0 };
        a.renew();
        a
    }

    /// Err once this look cost too much.
    fn spend(&self) -> Result<(), ()> {
        let most = if self.disk.removable() { BUDGET } else { LOOK_MS * pit::cycles_per_ms() };
        if self.now().wrapping_sub(self.began) > most { Err(()) } else { Ok(()) }
    }

    /// The polls of USB disks so far, or the CPU's own clock.
    fn now(&self) -> u64 {
        if self.disk.removable() { xhci::polls() } else { crate::rng::tsc() }
    }

    /// The disk's sector for its own sector `lba`, if `len` bytes from
    /// there on are inside.
    fn at(&self, lba: u32, len: usize) -> Result<u32, ()> {
        if lba as u64 + len.div_ceil(SECTOR) as u64 > self.sectors as u64 {
            return Err(());
        }
        Ok(self.start + lba)
    }
}

impl Sectors for Area {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        let lba = self.at(lba, buf.len())?;
        for (i, part) in buf.chunks_mut(xhci::MANY).enumerate() {
            self.spend()?;
            self.disk.read(lba + (i * (xhci::MANY / SECTOR)) as u32, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), ()> {
        let lba = self.at(lba, buf.len())?;
        for (i, part) in buf.chunks(xhci::MANY).enumerate() {
            self.spend()?;
            self.disk.write(lba + (i * (xhci::MANY / SECTOR)) as u32, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn renew(&mut self) {
        self.began = self.now();
    }

    fn count(&self) -> u32 {
        self.sectors
    }
}

/// Frames taken for a volume, given back with it.
struct Frames(u64, u64);

impl Frames {
    /// Zeros, for `bytes`.
    fn new(bytes: usize) -> Option<Frames> {
        let n = (bytes as u64).div_ceil(PAGE);
        let at = crate::process::frames().alloc_contiguous(n)?;
        // SAFETY: fresh, identity-mapped frames.
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, (n * PAGE) as usize) };
        Some(Frames(at, n))
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        crate::process::frames().free_contiguous(self.0, self.1);
    }
}

/// A volume encrypted by BitLocker: one file is there, which says so.
struct Locked(Area);

struct Entry {
    folder: bool,
    size: u32,
}

impl Locked {
    const FILE: &'static str = "locked-by-BitLocker.txt";
    const TEXT: &'static str = "This disk is encrypted by BitLocker: arcane cannot read what is on it.\n\
        To use it here, turn BitLocker off for it on the Windows PC it comes from.\n";

    fn find(&self, path: &str) -> Result<Entry, Error> {
        match path.trim_matches('/') {
            "" => Ok(Entry { folder: true, size: 0 }),
            p if p.eq_ignore_ascii_case(Self::FILE) => Ok(Entry { folder: false, size: Self::TEXT.len() as u32 }),
            _ => Err(Error::NotFound),
        }
    }

    fn list(&self, path: &str, f: &mut dyn FnMut(&str, bool)) -> Result<(), Error> {
        if !self.find(path)?.folder {
            return Err(Error::NotAFolder);
        }
        f(Self::FILE, false);
        Ok(())
    }

    fn read(&self, path: &str, offset: u32, buf: &mut [u8]) -> Result<usize, Error> {
        if self.find(path)?.folder {
            return Err(Error::IsAFolder);
        }
        let rest = Self::TEXT.as_bytes().get(offset as usize..).unwrap_or(&[]);
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }

    fn disk(&self) -> &Area {
        &self.0
    }

    fn disk_mut(&mut self) -> &mut Area {
        &mut self.0
    }
}

/// A file system, mounted.
#[allow(clippy::large_enum_variant)]
enum Volume {
    Fat(Fat<Area>),
    Exfat(Exfat<Area>),
    /// With the memory it uses.
    Ntfs { v: Ntfs<'static, Area>, _memory: Frames },
    Locked(Locked),
}

/// `$do` on the file system in `$v`, whichever it is.
macro_rules! on {
    ($v:expr, $f:ident => $do:expr) => {
        match $v {
            Volume::Fat($f) => $do,
            Volume::Exfat($f) => $do,
            Volume::Ntfs { v: $f, .. } => $do,
            Volume::Locked($f) => $do,
        }
    };
}

impl Volume {
    /// The file system of kind `kind` on `area`.
    fn mount(kind: Kind, area: Area) -> Result<Volume, Error> {
        match kind {
            Kind::Fat => Fat::mount(area).map(Volume::Fat).map_err(|(_, e)| e),
            Kind::Exfat => Exfat::mount(area).map(Volume::Exfat).map_err(|(_, e)| e),
            Kind::Ntfs => {
                // Too little memory now: tried again, as what does not read.
                let frames = Frames::new(size_of::<ntfs::Memory>()).ok_or(Error::Io)?;
                // SAFETY: zeros are a `Memory`, in frames only this volume
                // has, and which go when it does.
                let memory = unsafe { &mut *(frames.0 as *mut ntfs::Memory) };
                Ok(Volume::Ntfs { v: Ntfs::mount(area, memory)?, _memory: frames })
            }
            Kind::BitLocker => Ok(Volume::Locked(Locked(area))),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Volume::Fat(f) if f.kind() == fat::Kind::Fat32 => "FAT32",
            Volume::Fat(_) => "FAT16",
            Volume::Exfat(_) => "exFAT",
            Volume::Ntfs { .. } => "NTFS (read only)",
            Volume::Locked(_) => "locked by BitLocker",
        }
    }

    fn disk(&self) -> &Area {
        on!(self, f => f.disk())
    }
}

/// `usb<n>`, or `sata0p2`.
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
        self.0.get_mut(self.1..self.1 + s.len()).ok_or(core::fmt::Error)?.copy_from_slice(s.as_bytes());
        self.1 += s.len();
        Ok(())
    }
}

struct Place {
    volume: Volume,
    name: Name,
}

/// Volumes mounted at once, at most, and partitions of a disk looked at.
const MAX_PLACES: usize = 16;
/// Tries to look at a disk that failed to read: it may still be waking up.
const TRIES: u8 = 3;

/// Filled by `init`: `None` is not all zeros, and would be in jinxed's file.
static mut PLACES: MaybeUninit<[Option<Place>; MAX_PLACES]> = MaybeUninit::uninit();
/// The disks looked at, and how many more tries each gets.
static mut LOOKED: [Option<(Blk, u8)>; block::MAX] = [None; block::MAX];
/// The number of the next stick mounted: a name is never given again, so
/// a file opened on a stick taken out is never found on the next one.
static mut NEXT: u32 = 0;

fn places() -> &'static mut [Option<Place>; MAX_PLACES] {
    // SAFETY: `init` ran, jinxed runs one thing at a time, and the timer never
    // comes here.
    unsafe { (*core::ptr::addr_of_mut!(PLACES)).assume_init_mut() }
}

fn looked() -> &'static mut [Option<(Blk, u8)>; block::MAX] {
    // SAFETY: as `places`.
    unsafe { &mut *core::ptr::addr_of_mut!(LOOKED) }
}

/// Matches the places to the disks there are now.
fn refresh() {
    let now = || block::found().iter().flatten().copied().filter(|d| !d.removable()).chain(xhci::disks().map(Blk::Usb));
    for l in looked().iter_mut() {
        if let Some((d, _)) = l.filter(|(d, _)| !now().any(|n| n.same(d))) {
            leave(&d);
            *l = None;
        }
    }
    let arcane = crate::disk::usb_disk().map(Blk::Usb);
    for d in now() {
        let there = looked().iter().position(|l| l.is_some_and(|(o, _)| o.same(&d)));
        let Some(i) = there.or_else(|| looked().iter().position(Option::is_none)) else { return };
        let left = looked()[i].map_or(TRIES, |l| l.1);
        if left == 0 {
            continue;
        }
        // Marked first: the look at it may fail.
        looked()[i] = Some((d, left - 1));
        if arcane.is_some_and(|j| j.same(&d)) || look(d).is_ok() {
            looked()[i] = Some((d, 0));
        }
    }
}

/// Mounts what is on `disk`. Err if it is to be looked at again: it does
/// not read, and nothing was found.
fn look(disk: Blk) -> Result<(), Error> {
    let mut whole = Area::new(disk, 0, disk.sectors());
    let mut s = [0; SECTOR];
    whole.read(0, &mut s).map_err(|_| Error::Io)?;
    let mut parts = [None; MAX_PLACES];
    if volume::kind(&s, whole.sectors).is_some() {
        parts[0] = Some(Part { n: 0, start: 0, sectors: whole.sectors, kind: Type::Basic });
    } else {
        let mut n = 0;
        volume::parts(&mut whole, &s, &mut |p| {
            if p.kind.holds_files() {
                parts[n] = Some(p);
                n += 1;
            }
            n < MAX_PLACES
        })?;
    }
    let (mut some, mut again) = (false, false);
    for p in parts.iter().flatten() {
        match add(disk, p, whole.began) {
            Ok(()) => some = true,
            Err(Error::Io) => again = true,
            Err(_) => {}
        }
    }
    if again && !some { Err(Error::Io) } else { Ok(()) }
}

/// Mounts what is on partition `p` of `disk`, whose look began at `began`.
fn add(disk: Blk, p: &Part, began: u64) -> Result<(), Error> {
    let mut area = Area { disk, start: p.start, sectors: p.sectors, began };
    let mut s = [0; SECTOR];
    area.read(0, &mut s).map_err(|_| Error::Io)?;
    let kind = volume::kind(&s, area.sectors).ok_or(Error::NotFat)?;
    if !disk.removable() && !matches!(kind, Kind::Ntfs | Kind::BitLocker) {
        return Err(Error::NotFat);
    }
    let place = places().iter_mut().find(|p| p.is_none()).ok_or(Error::Full)?;
    let volume = Volume::mount(kind, area)?;
    let name = match disk {
        Blk::Usb(d) => {
            d.keep();
            // SAFETY: as `places`.
            let n = unsafe { NEXT };
            unsafe { NEXT = n.wrapping_add(1) };
            Name::new(format_args!("usb{n}"))
        }
        _ if p.n == 0 => Name::new(format_args!("{}", disk.name())),
        _ => Name::new(format_args!("{}p{}", disk.name(), p.n)),
    };
    let mut log = crate::serial::Serial;
    let _ = write!(log, "{}: {}", if disk.removable() { "usb" } else { "disk" }, disk.name());
    if p.n > 0 {
        let _ = write!(log, " partition {}", p.n);
    }
    let _ = writeln!(log, " is {}, in {}/{}", volume.kind(), MEDIA, name.as_str());
    *place = Some(Place { volume, name });
    Ok(())
}

/// Forgets the volumes of `disk`.
fn leave(disk: &Blk) {
    for place in places().iter_mut() {
        if place.as_ref().is_some_and(|p| p.volume.disk().disk.same(disk)) {
            *place = None;
        }
    }
}

/// Forgets what was on `disk`, for good: arcane is being put on it.
pub fn forget(disk: &Blk) {
    leave(disk);
    let i = looked().iter().position(|l| l.is_some_and(|(o, _)| o.same(disk)));
    if let Some(l) = i.or_else(|| looked().iter().position(Option::is_none)) {
        looked()[l] = Some((*disk, 0));
    }
}

/// The volume named at the start of `rest` ("usb0/..."), and what follows;
/// its look begins now.
fn stick(rest: &str) -> Result<(&'static mut Volume, &str), jfs::Error> {
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    refresh();
    let p = places().iter_mut().flatten().find(|p| p.name.as_str() == name).ok_or(jfs::Error::NotFound)?;
    on!(&mut p.volume, f => f.disk_mut().renew());
    Ok((&mut p.volume, inner))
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

fn error(e: Error) -> jfs::Error {
    match e {
        Error::NotFound => jfs::Error::NotFound,
        Error::NotAFolder => jfs::Error::NotAFolder,
        Error::IsAFolder => jfs::Error::IsAFolder,
        Error::Exists => jfs::Error::Exists,
        Error::NotEmpty => jfs::Error::NotEmpty,
        Error::Full => jfs::Error::DiskFull,
        Error::BadName => jfs::Error::BadName,
        Error::IntoItself => jfs::Error::IntoItself,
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
    Some(stick(rest).and_then(|(f, inner)| {
        let (folder, size) = on!(f, f => f.find(inner).map(|e| (e.folder, e.size))).map_err(error)?;
        let kind = if folder { jfs::Kind::Folder } else { jfs::Kind::File };
        Ok(jfs::Info { kind, size })
    }))
}

fn list(path: &str, out: &mut dyn FnMut(&str, bool)) -> Option<Result<(), jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        refresh();
        for p in places().iter().flatten() {
            out(p.name.as_str(), true);
        }
        return Some(Ok(()));
    }
    Some(stick(rest).and_then(|(f, inner)| on!(f, f => f.list(inner, out)).map_err(error)))
}

fn read(path: &str, offset: u32, buf: &mut [u8]) -> Option<Result<usize, jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Err(jfs::Error::IsAFolder));
    }
    Some(stick(rest).and_then(|(f, inner)| on!(f, f => f.read(inner, offset, buf)).map_err(error)))
}

/// `usb` in `/arcane`, while a stick is there.
fn more(folder: &str, out: &mut dyn FnMut(&str)) {
    if folder != jfs::parent(MEDIA) {
        return;
    }
    refresh();
    if places().iter().any(Option::is_some) {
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
    let (f, _) = stick(name)?;
    let t = crate::rtc::now();
    let now = fat::date_time(t.year as u32, t.month as u32, t.day as u32, t.hour as u32, t.minute as u32, t.second as u32);
    let r = match f {
        Volume::Fat(f) => {
            f.set_time(now);
            f.change(c)
        }
        Volume::Exfat(f) => {
            f.set_time(now);
            f.change(c)
        }
        // Only read.
        Volume::Ntfs { .. } | Volume::Locked(_) => return Err(jfs::Error::Protected),
    }
    .map_err(error);
    // Out of the stick's cache, so that it can be taken out after. Err if
    // it is gone or stuck: `move` must not delete the first one then.
    r.and(f.disk().disk.flush().map_err(|_| jfs::Error::Io))
}

static MOUNTED: Mounted = Mounted { info, list, read, more, change };

pub fn init() {
    // SAFETY: at boot, once, before `places` is called.
    unsafe {
        let p = core::ptr::addr_of_mut!(PLACES) as *mut Option<Place>;
        (0..MAX_PLACES).for_each(|i| p.add(i).write(None));
    }
    fs::set_mounted(&MOUNTED);
}
