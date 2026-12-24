//! USB disks and sticks, whichever controller they are on (`xhci`, `hcd`):
//! what `block` and `media` read and write.

use jinxed::memory::PAGE;
use jinxed::usb::msc::{self, Fault, Part};

use crate::usbbus::{delay, next_gen};
use crate::{hcd, xhci};

/// USB disks jinxed keeps.
pub const MAX_DISKS: usize = 4;
/// Most bytes one command moves, and the pages they go through.
pub const MANY: usize = 65536;
pub const DATA_PAGES: usize = MANY / PAGE as usize;

/// What a disk says of itself.
#[derive(Clone, Copy, Default)]
pub struct About {
    sectors: u32,
    model: [u8; 25],
    model_len: usize,
}

/// Where in a disk's page the command goes, and the status comes.
const CBW_AT: u64 = 0;
const CSW_AT: u64 = 0x100;
/// A transfer that takes more polls than this (about 100 ms) is slow; a
/// disk slow this many times before it is kept is given up.
const SLOW_POLLS: u32 = 1000;
const SLOW_MAX: u32 = 8;

/// The bulk endpoints of a disk, on its controller.
pub trait Bulk {
    /// One transfer of `len` bytes over `bufs` (pages, but for a short
    /// one), for up to about `ms`: the bytes moved.
    fn bulk(&mut self, into: bool, bufs: &[u64], len: u32, ms: u32) -> Result<u32, Fault>;
    /// Starts a stalled endpoint again. False if that failed.
    fn unstall(&mut self, into: bool) -> bool;
    /// How many polls the last transfer took.
    fn polls(&self) -> u32;
    /// How long (ms) a device jinxed does not know well may take.
    fn patience(&self) -> u32;
}

/// A disk, whichever controller it is on: its pages, and the tag of its
/// last command.
pub struct Unit {
    /// Which disk this is, of all plugged in since boot.
    pub gen: u32,
    pub about: About,
    page: u64,
    data: [u64; DATA_PAGES],
    tag: u32,
    /// Transfers that were slow, while it was not kept.
    slow: u32,
    /// Files on it are in use: it may take its time.
    kept: bool,
    /// A transfer did not end, or the disk was too slow: it is not used
    /// again.
    failed: bool,
}

/// One command, `ms` at most for each of its parts (`msc::transact`).
struct Command<'a>(&'a mut Unit, &'a mut dyn Bulk, u32);

impl msc::Transport for Command<'_> {
    fn bulk(&mut self, part: Part, into: bool, len: u32) -> Result<u32, Fault> {
        let Command(u, b, ms) = self;
        let r = match part {
            Part::Command => b.bulk(into, &[u.page + CBW_AT], len, *ms),
            Part::Data => b.bulk(into, &u.data, len, *ms),
            Part::Status => b.bulk(into, &[u.page + CSW_AT], len, *ms),
        };
        if b.polls() > SLOW_POLLS && !u.kept {
            u.slow += 1;
            u.failed |= u.slow >= SLOW_MAX;
        }
        r
    }

    fn unstall(&mut self, into: bool) -> bool {
        self.1.unstall(into)
    }
}

impl Unit {
    /// The disk with these endpoints, if it says it is one, of 512-byte
    /// sectors. `more` gives it pages.
    pub fn new(b: &mut dyn Bulk, mut more: impl FnMut() -> Option<u64>) -> Option<Unit> {
        let mut data = [0; DATA_PAGES];
        for p in data.iter_mut() {
            *p = more()?;
        }
        let mut u = Unit { gen: 0, about: About::default(), page: more()?, data, tag: 0, slow: 0, kept: false, failed: false };
        u.identify(b)?;
        u.gen = next_gen();
        Some(u)
    }

    /// Asks it what it is and how big.
    fn identify(&mut self, b: &mut dyn Bulk) -> Option<()> {
        self.scsi(b, &msc::INQUIRY, Some((true, msc::INQUIRY_LEN as u32))).ok()?;
        if !msc::is_disk(self.reply(msc::INQUIRY_LEN as usize)) {
            return None;
        }
        let mut model = [0; 25];
        self.about.model_len = msc::model(self.reply(msc::INQUIRY_LEN as usize), &mut model);
        self.about.model = model;
        // A disk just plugged in first says so (unit attention), or that it
        // is getting ready.
        for _ in 0..5 {
            if self.scsi(b, &msc::TEST_UNIT_READY, None).is_ok() {
                self.scsi(b, &msc::READ_CAPACITY, Some((true, 8))).ok()?;
                self.about.sectors = msc::sectors(self.reply(8))?;
                return Some(());
            }
            if self.failed {
                break;
            }
            let _ = self.scsi(b, &msc::REQUEST_SENSE, Some((true, 18)));
            delay(100);
        }
        None
    }

    /// The first bytes the last command read.
    fn reply(&self, n: usize) -> &[u8] {
        // SAFETY: its own page.
        unsafe { core::slice::from_raw_parts(self.data[0] as *const u8, n) }
    }

    /// SCSI command `cdb`, with `data` (read from the disk, length) in its
    /// data pages. Err if it failed; a transfer that did not end marks the
    /// disk failed.
    fn scsi(&mut self, b: &mut dyn Bulk, cdb: &[u8], data: Option<(bool, u32)>) -> Result<(), ()> {
        if self.failed {
            return Err(());
        }
        self.tag = self.tag.wrapping_add(1);
        let (into, len) = data.unwrap_or((false, 0));
        let cbw = msc::cbw(self.tag, len, into, cdb);
        let ms = match self.kept {
            false => b.patience(),
            // Sticks stop to erase, hard disks to spin up, and to write out
            // what they hold.
            true if cdb[0] == msc::SYNC_CACHE[0] => 30_000,
            true => 10_000,
        };
        // SAFETY: its own page.
        unsafe {
            core::ptr::copy_nonoverlapping(cbw.as_ptr(), (self.page + CBW_AT) as *mut u8, cbw.len());
            core::ptr::write_bytes((self.page + CSW_AT) as *mut u8, 0, msc::CSW_LEN);
        }
        let status = msc::transact(&mut Command(self, b, ms), into, len, |Command(u, ..)| {
            msc::csw(unsafe { core::slice::from_raw_parts((u.page + CSW_AT) as *const u8, msc::CSW_LEN) }, u.tag)
        });
        self.failed |= status == msc::Status::Lost;
        if status == msc::Status::Passed && !self.failed { Ok(()) } else { Err(()) }
    }
}

/// Polls (about 0.1 ms each) every wait on the controllers took so far:
/// what reading a USB disk cost, as jinxed has no clock running then.
pub fn polls() -> u64 {
    xhci::polls().wrapping_add(hcd::polls())
}

/// The USB disks plugged in now.
pub fn disks() -> impl Iterator<Item = UsbDisk> {
    (0..MAX_DISKS).filter_map(|i| xhci::disk_at(i).or_else(|| hcd::disk_at(i)))
}

/// A USB disk, for `block`: which one, its size and its name.
#[derive(Clone, Copy)]
pub struct UsbDisk {
    index: usize,
    gen: u32,
    about: About,
}

#[derive(Debug)]
pub struct IoError;

const NAMES: [&str; MAX_DISKS] = ["usb0", "usb1", "usb2", "usb3"];

impl UsbDisk {
    /// Disk `u`, at place `index`.
    pub fn new(index: usize, u: &Unit) -> UsbDisk {
        UsbDisk { index, gen: u.gen, about: u.about }
    }

    pub fn name(&self) -> &'static str {
        NAMES[self.index]
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// Whether `other` is this very disk (not one plugged in in its place).
    pub fn same(&self, other: &UsbDisk) -> bool {
        self.index == other.index && self.gen == other.gen
    }

    pub fn sectors(&self) -> u32 {
        self.about.sectors
    }

    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.about.model[..self.about.model_len]).unwrap_or("USB disk")
    }

    /// Runs `f` with this disk, if it is still there.
    fn with(&self, mut f: impl FnMut(&mut Unit, &mut dyn Bulk) -> Result<(), ()>) -> Result<(), IoError> {
        let r = xhci::with_disk(self.index, self.gen, &mut f).or_else(|| hcd::with_disk(self.index, self.gen, &mut f));
        r.unwrap_or(Err(())).map_err(|_| IoError)
    }

    /// The files on this disk are used from now on: it is given time to
    /// answer, and no longer given up for being slow.
    pub fn keep(&self) {
        let _ = self.with(|u, _| {
            u.kept = true;
            Ok(())
        });
    }

    /// Whether `len` bytes from sector `lba` are whole sectors of the disk.
    fn holds(&self, lba: u32, len: usize) -> Result<(), IoError> {
        let end = lba as u64 + (len / msc::SECTOR as usize) as u64;
        if !len.is_multiple_of(msc::SECTOR as usize) || lba >= self.about.sectors || end > self.about.sectors as u64 {
            return Err(IoError);
        }
        Ok(())
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors), `MANY`
    /// bytes a command.
    pub fn read_many(&self, mut lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks_mut(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|u, b| {
                u.scsi(b, &msc::read10(lba, n as u16), Some((true, part.len() as u32)))?;
                for (to, from) in part.chunks_mut(PAGE as usize).zip(u.data) {
                    // SAFETY: one of the disk's own pages, a page at most.
                    unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to.as_mut_ptr(), to.len()) };
                }
                Ok(())
            })?;
            lba += n;
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from sector `lba` on, as `read_many`.
    pub fn write_many(&self, mut lba: u32, buf: &[u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|u, b| {
                for (from, to) in part.chunks(PAGE as usize).zip(u.data) {
                    // SAFETY: as in `read_many`.
                    unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), to as *mut u8, from.len()) };
                }
                u.scsi(b, &msc::write10(lba, n as u16), Some((false, part.len() as u32)))
            })?;
            lba += n;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), IoError> {
        // A stick that does not know SYNCHRONIZE CACHE has nothing to flush.
        self.with(|u, b| {
            let _ = u.scsi(b, &msc::SYNC_CACHE, None);
            if u.failed { Err(()) } else { Ok(()) }
        })
    }
}
