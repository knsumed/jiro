//! USB sticks' and SD cards' files, under `/arcane/usb`: each one jinxed does
//! not keep arcane's own files on, with a FAT16, FAT32 or exFAT file system, is
//! `/arcane/usb/usb0`, then `usb1`, ... in the order they are mounted (a name
//! is never given twice). A stick is looked at when something under
//! `/arcane/usb` is (never from the timer), and forgotten when it is taken
//! out.

use jinxed::fat::{self, Exfat, Fat};
use jinxed::fs::{self, Mounted, MEDIA};

use crate::block::Blk;
use crate::{sdhci, usbdisk};

/// Sticks and cards there may be at once.
const MAX_DISKS: usize = usbdisk::MAX_DISKS + sdhci::MAX_SLOTS;

/// What one look at a stick may cost (polls of about 0.1 ms, about 5 s):
/// a stick that answers slowly, or a file system made to be walked for
/// long, cannot stop arcane for more. Past it, the look fails.
const BUDGET: u64 = 50_000;

/// What waiting for sticks and cards cost so far, in polls as above.
fn polls() -> u64 {
    usbdisk::polls().wrapping_add(sdhci::polls())
}

/// A stick or card, as FAT sees it, and when the look at it began.
struct Stick(Blk, u64);

impl Stick {
    /// Err once this look cost too much.
    fn spend(&self) -> Result<(), ()> {
        if polls().wrapping_sub(self.1) > BUDGET { Err(()) } else { Ok(()) }
    }
}

impl fat::Sectors for Stick {
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks_mut(usbdisk::MANY).enumerate() {
            self.spend()?;
            self.0.read(lba + (i * (usbdisk::MANY / fat::SECTOR)) as u32, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), ()> {
        for (i, part) in buf.chunks(usbdisk::MANY).enumerate() {
            self.spend()?;
            self.0.write(lba + (i * (usbdisk::MANY / fat::SECTOR)) as u32, part).map_err(|_| ())?;
        }
        Ok(())
    }

    fn renew(&mut self) {
        self.1 = polls();
    }

    fn count(&self) -> u32 {
        self.0.sectors()
    }

    fn shift(&self) -> u8 {
        self.0.shift()
    }
}

/// A stick's file system.
#[allow(clippy::large_enum_variant)]
enum Volume {
    Fat(Fat<Stick>),
    Exfat(Exfat<Stick>),
}

/// `$do` on the file system in `$v`, whichever it is.
macro_rules! on {
    ($v:expr, $f:ident => $do:expr) => {
        match $v {
            Volume::Fat($f) => $do,
            Volume::Exfat($f) => $do,
        }
    };
}

impl Volume {
    fn mount(disk: Stick) -> Result<Volume, fat::Error> {
        match Fat::mount(disk) {
            Ok(f) => Ok(Volume::Fat(f)),
            Err((disk, fat::Error::NotFat)) => Exfat::mount(disk).map(Volume::Exfat).map_err(|(_, e)| e),
            Err((_, e)) => Err(e),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Volume::Fat(f) if f.kind() == fat::Kind::Fat32 => "FAT32",
            Volume::Fat(_) => "FAT16",
            Volume::Exfat(_) => "exFAT",
        }
    }

    fn disk(&self) -> &Stick {
        on!(self, f => f.disk())
    }
}

/// Tries to mount a stick that failed to read: it may still be waking up.
const TRIES: u8 = 3;

#[allow(clippy::large_enum_variant)]
enum Place {
    Empty,
    /// Mounted as `usb<n>`.
    Mounted(Volume, u32),
    /// Looked at, and not FAT nor exFAT (or the disk arcane's files are on, or one
    /// arcane was put on), or still unreadable after `TRIES`.
    Not(Blk),
    /// Unreadable so far: tried that many times.
    Again(Blk, u8),
}

static mut PLACES: [Place; MAX_DISKS] = [const { Place::Empty }; MAX_DISKS];
/// The number of the next stick mounted: a name is never given again, so
/// a file opened on a stick taken out is never found on the next one.
static mut NEXT: u32 = 0;

fn places() -> &'static mut [Place; MAX_DISKS] {
    // SAFETY: jinxed runs one thing at a time, and the timer never comes here.
    unsafe { &mut *core::ptr::addr_of_mut!(PLACES) }
}

/// `usb<n>`.
struct Name([u8; 16], usize);

impl Name {
    fn new(n: u32) -> Name {
        let mut b = [0u8; 16];
        b[..3].copy_from_slice(b"usb");
        let mut d = [0u8; 10];
        let (mut n, mut k) = (n, d.len());
        loop {
            k -= 1;
            d[k] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let len = d.len() - k;
        b[3..3 + len].copy_from_slice(&d[k..]);
        Name(b, 3 + len)
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0[..self.1]).unwrap_or("usb")
    }
}

/// The stick or card in place `i` now.
fn now(i: usize) -> Option<Blk> {
    match i.checked_sub(usbdisk::MAX_DISKS) {
        None => usbdisk::disks().find(|d| d.index() == i).map(Blk::Usb),
        Some(slot) => sdhci::disks().find(|d| d.index() == slot && !d.emmc()).map(Blk::Sd),
    }
}

/// Matches the places to the sticks and cards there now.
fn refresh() {
    sdhci::refresh();
    let arcane = crate::disk::arcane_disk();
    for (i, place) in places().iter_mut().enumerate() {
        let now = now(i);
        let same = match (&*place, &now) {
            (Place::Mounted(f, _), Some(d)) => f.disk().0.same(d),
            (Place::Not(old), Some(d)) => old.same(d),
            (Place::Again(old, n), Some(d)) => old.same(d) && *n >= TRIES,
            (Place::Empty, None) => true,
            _ => false,
        };
        if same {
            continue;
        }
        let tried = match &*place {
            Place::Again(old, n) if now.is_some_and(|d| old.same(&d)) => *n,
            _ => 0,
        };
        *place = match now {
            None => Place::Empty,
            Some(d) if arcane.is_some_and(|j| j.same(&d)) => Place::Not(d),
            Some(d) => match Volume::mount(Stick(d, polls())) {
                Ok(f) => {
                    d.keep();
                    // SAFETY: as `places`.
                    let n = unsafe { NEXT };
                    unsafe { NEXT = n.wrapping_add(1) };
                    let mut log = crate::serial::Serial;
                    let _ = core::fmt::Write::write_fmt(
                        &mut log,
                        format_args!("{}: {} is {}, in {}/{}\n", if matches!(d, Blk::Usb(_)) { "usb" } else { "card" }, d.name(), f.kind(), MEDIA, Name::new(n).as_str()),
                    );
                    Place::Mounted(f, n)
                }
                Err(fat::Error::Io) if tried + 1 < TRIES => Place::Again(d, tried + 1),
                Err(_) => Place::Not(d),
            },
        };
    }
}

/// Calls `f` with the name in `/arcane/usb` of each stick mounted now, and
/// its file system (it does not look for new ones).
pub fn mounted(mut f: impl FnMut(&str, &'static str)) {
    for p in places() {
        if let Place::Mounted(v, n) = p {
            f(Name::new(*n).as_str(), if matches!(v, Volume::Exfat(_)) { "exfat" } else { "vfat" });
        }
    }
}

/// Forgets what was on `disk`: arcane is being put on it.
pub fn forget(disk: &Blk) {
    for place in places().iter_mut() {
        if let Place::Mounted(f, _) = place {
            if f.disk().0.same(disk) {
                *place = Place::Not(*disk);
            }
        }
    }
}

/// The stick named at the start of `rest` ("usb0/..."), and what follows;
/// its look begins now.
fn stick(rest: &str) -> Result<(&'static mut Volume, &str), jfs::Error> {
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    refresh();
    places()
        .iter_mut()
        .find_map(|p| match p {
            Place::Mounted(f, n) if Name::new(*n).as_str() == name => Some(f),
            _ => None,
        })
        .map(|f| {
            on!(&mut *f, f => f.disk_mut().1 = polls());
            (f, inner)
        })
        .ok_or(jfs::Error::NotFound)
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
        let e = on!(f, f => f.find(inner)).map_err(error)?;
        let kind = if e.folder { jfs::Kind::Folder } else { jfs::Kind::File };
        Ok(jfs::Info { kind, size: e.size })
    }))
}

fn list(path: &str, out: &mut dyn FnMut(&str, bool)) -> Option<Result<(), jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        refresh();
        for p in places().iter() {
            if let Place::Mounted(_, n) = p {
                out(Name::new(*n).as_str(), true);
            }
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
    if places().iter().any(|p| matches!(p, Place::Mounted(..))) {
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
    let r = on!(&mut *f, f => {
        f.set_time(now);
        f.change(c)
    })
    .map_err(error);
    // Out of the stick's cache, so that it can be taken out after. Err if
    // it is gone or stuck: `move` must not delete the first one then.
    r.and(f.disk().0.flush().map_err(|_| jfs::Error::Io))
}

static MOUNTED: Mounted = Mounted { info, list, read, more, change };

pub fn init() {
    fs::set_mounted(&MOUNTED);
}
