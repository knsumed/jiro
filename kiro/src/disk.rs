//! The jiro file system at boot: jfs on the ATA disk, or, when there is no
//! usable disk, on a RAM disk (files are then lost at power off).

use core::ptr::addr_of_mut;

use jfs::{Disk, Error, Table, Volume, SECTOR};
use kiro::memory::frames::FrameAllocator;
use kiro::memory::PAGE;

use crate::arch::ata::Ata;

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

    fn at(&self, lba: u32) -> Result<*mut u8, Error> {
        let frame = self.frames.get((lba / SECTORS_PER_FRAME) as usize).ok_or(Error::Io)?;
        Ok((frame + (lba % SECTORS_PER_FRAME) as u64 * SECTOR as u64) as *mut u8)
    }
}

pub enum Drive {
    Ata(Ata),
    Ram(RamDisk),
}

impl Drive {
    pub fn in_memory(&self) -> bool {
        matches!(self, Drive::Ram(_))
    }
}

impl Disk for Drive {
    fn sectors(&self) -> u32 {
        match self {
            Drive::Ata(a) => a.sectors(),
            Drive::Ram(_) => RAM_FRAMES as u32 * SECTORS_PER_FRAME,
        }
    }

    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        match self {
            Drive::Ata(a) => a.read(lba, buf).map_err(|_| Error::Io),
            Drive::Ram(r) => {
                let p = r.at(lba)?;
                unsafe { core::ptr::copy_nonoverlapping(p, buf.as_mut_ptr(), SECTOR) };
                Ok(())
            }
        }
    }

    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), Error> {
        match self {
            Drive::Ata(a) => a.write(lba, buf).map_err(|_| Error::Io),
            Drive::Ram(r) => {
                let p = r.at(lba)?;
                unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), p, SECTOR) };
                Ok(())
            }
        }
    }

    fn flush(&mut self) -> Result<(), Error> {
        match self {
            Drive::Ata(a) => a.flush().map_err(|_| Error::Io),
            Drive::Ram(_) => Ok(()),
        }
    }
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
}

static mut TABLE: Table = Table::new();
static mut VOLUME: core::mem::MaybeUninit<Files> = core::mem::MaybeUninit::uninit();

fn table() -> &'static mut Table {
    // SAFETY: only `mount` takes it, and a failed mount gives it up.
    unsafe { &mut *addr_of_mut!(TABLE) }
}

/// Why the files are in memory, when they are.
pub enum Mounted {
    Disk,
    NoDisk,
    NotJfs,
    BadTable,
    Unreadable,
}

/// The files of jiro, for jsh and for programs' syscalls. `mount` must have
/// run. Borrows are short: kiro never switches tasks in the middle of one.
pub fn files() -> &'static mut Files {
    // SAFETY: written by `mount` at boot, before any task exists.
    unsafe { (*addr_of_mut!(VOLUME)).assume_init_mut() }
}

/// Mounts the ATA disk, or makes a RAM disk with the standard folders.
pub fn mount(frames: &mut FrameAllocator) -> (&'static mut Files, Mounted) {
    let (volume, how) = match Ata::detect() {
        None => (ram(frames), Mounted::NoDisk),
        Some(ata) => match Volume::mount(Drive::Ata(ata), table()) {
            Ok(v) => (v, Mounted::Disk),
            Err(Error::NotJfs) => (ram(frames), Mounted::NotJfs),
            Err(Error::Io) => (ram(frames), Mounted::Unreadable),
            Err(_) => (ram(frames), Mounted::BadTable),
        },
    };
    // SAFETY: called once, at boot; VOLUME is never read before this.
    let slot = unsafe { &mut *addr_of_mut!(VOLUME) };
    (slot.write(volume), how)
}

fn ram(frames: &mut FrameAllocator) -> Files {
    let disk = RamDisk::new(frames).expect("no memory for the RAM disk");
    let mut v = Volume::format(Drive::Ram(disk), table()).expect("cannot format the RAM disk");
    for f in ["/jiro/home", "/jiro/system", "/jiro/system/programs"] {
        v.make_folder(f).expect("cannot make the RAM disk folders");
    }
    v
}
