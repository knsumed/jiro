//! USB sticks' files, read only, under `/jiro/usb`: each USB disk kiro does
//! not keep jiro's own files on, with a FAT16 or FAT32 file system, is
//! `/jiro/usb/usb0`, `/jiro/usb/usb1`, ... by the name of its disk. A stick
//! is looked at when something under `/jiro/usb` is (never from the
//! timer), and forgotten when it is taken out.

use kiro::fat::{self, Fat};
use kiro::fs::{self, Mounted, MEDIA};

use crate::xhci::{self, UsbDisk, MAX_DISKS};

/// A USB disk, as FAT sees it.
struct Stick(UsbDisk);

impl fat::Sectors for Stick {
    fn read(&mut self, lba: u32, buf: &mut [u8; fat::SECTOR]) -> Result<(), ()> {
        self.0.read(lba, buf).map_err(|_| ())
    }

    fn count(&self) -> u32 {
        self.0.sectors()
    }
}

enum Place {
    Empty,
    Mounted(Fat<Stick>),
    /// Looked at, and not FAT (or the disk jiro's files are on).
    Not(UsbDisk),
}

static mut PLACES: [Place; MAX_DISKS] = [const { Place::Empty }; MAX_DISKS];

fn places() -> &'static mut [Place; MAX_DISKS] {
    // SAFETY: kiro runs one thing at a time, and the timer never comes here.
    unsafe { &mut *core::ptr::addr_of_mut!(PLACES) }
}

/// Matches the places to the USB disks plugged in now.
fn refresh() {
    let jiro = crate::disk::usb_disk();
    for (i, place) in places().iter_mut().enumerate() {
        let now = xhci::disks().find(|d| d.index() == i);
        let same = match (&*place, &now) {
            (Place::Mounted(f), Some(d)) => f.disk().0.same(d),
            (Place::Not(old), Some(d)) => old.same(d),
            (Place::Empty, None) => true,
            _ => false,
        };
        if same {
            continue;
        }
        *place = match now {
            None => Place::Empty,
            Some(d) if jiro.is_some_and(|j| j.same(&d)) => Place::Not(d),
            Some(d) => match Fat::mount(Stick(d)) {
                Ok(f) => {
                    let mut log = crate::serial::Serial;
                    let kind = if f.kind() == fat::Kind::Fat32 { "FAT32" } else { "FAT16" };
                    let _ = core::fmt::Write::write_fmt(&mut log, format_args!("usb: {} is {}, in {}/{}\n", d.name(), kind, MEDIA, d.name()));
                    Place::Mounted(f)
                }
                Err(_) => Place::Not(d),
            },
        };
    }
}

/// The stick named at the start of `rest` ("usb0/..."), and what follows.
fn stick(rest: &str) -> Result<(&'static mut Fat<Stick>, &str), jfs::Error> {
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    refresh();
    places()
        .iter_mut()
        .find_map(|p| match p {
            Place::Mounted(f) if f.disk().0.name() == name => Some(f),
            _ => None,
        })
        .map(|f| (f, inner))
        .ok_or(jfs::Error::NotFound)
}

/// What is under `/jiro/usb` in `path`: None if it is not there, "" for
/// `/jiro/usb` itself.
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
        _ => jfs::Error::Io,
    }
}

fn info(path: &str) -> Option<Result<jfs::Info, jfs::Error>> {
    // `/jiro` is about to be listed: sticks are looked at first, so that
    // what that logs comes before the list.
    if path == jfs::parent(MEDIA) {
        refresh();
    }
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Ok(jfs::Info { kind: jfs::Kind::Folder, size: 0 }));
    }
    Some(stick(rest).and_then(|(f, inner)| {
        let e = f.find(inner).map_err(error)?;
        let kind = if e.folder { jfs::Kind::Folder } else { jfs::Kind::File };
        Ok(jfs::Info { kind, size: e.size })
    }))
}

fn list(path: &str, out: &mut dyn FnMut(&str, bool)) -> Option<Result<(), jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        refresh();
        for p in places().iter() {
            if let Place::Mounted(f) = p {
                out(f.disk().0.name(), true);
            }
        }
        return Some(Ok(()));
    }
    Some(stick(rest).and_then(|(f, inner)| f.list(inner, &mut |name, folder| out(name, folder)).map_err(error)))
}

fn read(path: &str, offset: u32, buf: &mut [u8]) -> Option<Result<usize, jfs::Error>> {
    let rest = under(path)?;
    if rest.is_empty() {
        return Some(Err(jfs::Error::IsAFolder));
    }
    Some(stick(rest).and_then(|(f, inner)| f.read(inner, offset, buf).map_err(error)))
}

/// `usb` in `/jiro`, while a stick is there.
fn more(folder: &str, out: &mut dyn FnMut(&str)) {
    if folder != jfs::parent(MEDIA) {
        return;
    }
    refresh();
    if places().iter().any(|p| matches!(p, Place::Mounted(_))) {
        out(jfs::name(MEDIA));
    }
}

static MOUNTED: Mounted = Mounted { info, list, read, more };

pub fn init() {
    fs::set_mounted(&MOUNTED);
}
