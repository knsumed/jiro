//! USB disks and sticks, whichever controller they are on (`xhci`, `hcd`):
//! what `block` and `media` read and write.

use core::fmt::Write;

use jinxed::memory::PAGE;
use jinxed::storage::scsi::{self, Outcome, TRIES};
use jinxed::usb::msc::{self, Fault, Part};

use crate::usbbus::{delay, next_gen};
use crate::{hcd, xhci};

/// USB disks jinxed keeps.
pub const MAX_DISKS: usize = 4;
/// Most bytes one command moves, and the pages they go through.
pub const MANY: usize = 65536;
pub const DATA_PAGES: usize = MANY / PAGE as usize;

/// Where in a disk's page the command goes, and the status comes.
pub const CBW_AT: u64 = 0;
pub const CSW_AT: u64 = 0x100;
/// A transfer that takes more polls than this (about 100 ms) is slow; a
/// disk slow this many times before it is kept is given up.
const SLOW_POLLS: u32 = 1000;
const SLOW_MAX: u32 = 8;
/// How long (ms) a disk in use may take: sticks stop to erase, hard disks to
/// spin up, and to write out what they hold.
const WAIT_KEPT_MS: u32 = 10_000;
const WAIT_SYNC_MS: u32 = 30_000;
/// How often, in ms, and how many times a disk that was plugged in and is
/// still starting is asked again.
const START_EVERY: u64 = 1000;
const START_TRIES: u32 = 30;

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
    /// Whether the timer waits for this: something was just plugged in.
    fn hot(&self) -> bool;
    /// One try of command `cdb` on a disk that speaks UAS, its page `page`
    /// and its data in `bufs`: how it ended, and the bytes moved. None: the
    /// disk is lost.
    fn uas(&mut self, _page: u64, _bufs: &[u64; DATA_PAGES], _cdb: &[u8], _data: Option<(bool, u32)>, _ms: u32) -> Option<(Outcome, u32)> {
        None
    }
}

/// A disk, whichever controller it is on: its pages, and the tag of its
/// last command.
pub struct Unit {
    /// Which disk this is, of all plugged in since boot.
    pub gen: u32,
    is: scsi::Disk,
    /// It speaks UAS, not the bulk-only transport.
    uas: bool,
    pub page: u64,
    data: [u64; DATA_PAGES],
    tag: u32,
    /// Transfers that were slow, while it was not kept.
    slow: u32,
    /// Files on it are in use: it may take its time.
    kept: bool,
    /// It is starting, and no disk yet: how many more times it is asked,
    /// and when next.
    starting: Option<(u32, u64)>,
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
        u.took(b.polls());
        r
    }

    fn unstall(&mut self, into: bool) -> bool {
        self.1.unstall(into)
    }
}

impl Unit {
    /// A disk not asked anything yet; `more` gives it pages.
    pub fn new(uas: bool, mut more: impl FnMut() -> Option<u64>) -> Option<Unit> {
        let mut data = [0; DATA_PAGES];
        for p in data.iter_mut() {
            *p = more()?;
        }
        Some(Unit { gen: next_gen(), is: scsi::Disk::NONE, uas, page: more()?, data, tag: 0, slow: 0, kept: false, starting: None, failed: false })
    }

    /// Asks it what it is and how big: true if it is a disk jinxed can use,
    /// false if it may be one once it has started, None if it is not.
    pub fn identify(&mut self, b: &mut dyn Bulk) -> Option<bool> {
        let simple = !self.uas;
        self.starting = match scsi::identify(&mut Probe { u: self, b, told: false }, simple) {
            Ok(is) => {
                self.is = is;
                None
            }
            Err(Outcome::NotReady) if !self.failed => Some((START_TRIES, 0)),
            Err(_) => return None,
        };
        Some(self.starting.is_none())
    }

    /// A page of its own, while nothing is asked.
    pub fn spare(&self) -> u64 {
        self.data[0]
    }

    /// Has it throw its medium out.
    pub fn eject(&mut self, b: &mut dyn Bulk) {
        let _ = self.scsi(b, &[0x1B, 0, 0, 0, 2, 0], None);
    }

    /// Whether it was starting, and may be asked again.
    pub fn is_due(&self, now: u64) -> bool {
        self.starting.is_some_and(|(_, at)| now >= at)
    }

    /// Asks it again whether it is ready, disk `i`. False: it is no use.
    pub fn start(&mut self, b: &mut dyn Bulk, i: usize, now: u64) -> bool {
        let left = self.starting.map_or(0, |s| s.0);
        match self.identify(b) {
            Some(true) => {
                let _ = writeln!(crate::serial::Serial, "usb: {} has started", NAMES[i]);
                true
            }
            Some(false) if left > 0 => {
                self.starting = Some((left - 1, now + START_EVERY));
                true
            }
            _ => false,
        }
    }

    /// The last transfer took `polls`. A slow one counts against a disk that
    /// is not kept.
    fn took(&mut self, polls: u32) {
        if polls > SLOW_POLLS && !self.kept {
            self.slow += 1;
            self.failed |= self.slow >= SLOW_MAX;
        }
    }

    /// How long command `cdb` may take, in ms.
    fn how_long(&self, b: &dyn Bulk, cdb: &[u8]) -> u32 {
        match self.kept {
            false => b.patience(),
            true if [msc::SYNC_CACHE[0], scsi::UNMAP].contains(&cdb[0]) => WAIT_SYNC_MS,
            true => WAIT_KEPT_MS,
        }
    }

    /// Has it write out what it holds.
    fn flush(&mut self, b: &mut dyn Bulk) -> Result<(), ()> {
        if self.uas {
            return match self.uas(b, &msc::SYNC_CACHE, None) {
                Ok(_) | Err(Outcome::Refused) => Ok(()),
                Err(_) => Err(()),
            };
        }
        for _ in 0..TRIES {
            if self.scsi(b, &msc::SYNC_CACHE, None).is_ok() {
                return Ok(());
            }
            // SAFETY: its first data page; what it does not send is zeros.
            unsafe { core::ptr::write_bytes(self.data[0] as *mut u8, 0, 18) };
            let _ = self.scsi(b, &msc::REQUEST_SENSE, Some((true, 18)));
            if self.failed {
                break;
            }
            // SAFETY: as above.
            match scsi::unflushed(unsafe { core::slice::from_raw_parts(self.data[0] as *const u8, 18) }) {
                Outcome::Good | Outcome::Refused => return Ok(()),
                Outcome::Again => delay(100),
                _ => break,
            }
        }
        Err(())
    }

    /// Command `cdb` over UAS, as `scsi`, asked again if the disk was not
    /// ready for it: the bytes moved.
    fn uas(&mut self, b: &mut dyn Bulk, cdb: &[u8], data: Option<(bool, u32)>) -> Result<u32, Outcome> {
        for _ in 0..TRIES {
            if self.failed {
                return Err(Outcome::Failed);
            }
            let r = b.uas(self.page, &self.data, cdb, data, self.how_long(b, cdb));
            self.took(b.polls());
            match r {
                Some((Outcome::Good, n)) => return Ok(n),
                Some((Outcome::Again, _)) => delay(100),
                Some((o, _)) => return Err(o),
                None => self.failed = true,
            }
        }
        Err(if self.failed { Outcome::Failed } else { Outcome::Again })
    }

    /// SCSI command `cdb`, with `data` (read from the disk, length) in its
    /// data pages. Err if it failed; a transfer that did not end marks the
    /// disk failed.
    fn scsi(&mut self, b: &mut dyn Bulk, cdb: &[u8], data: Option<(bool, u32)>) -> Result<(), ()> {
        if self.failed {
            return Err(());
        }
        if self.uas {
            let n = self.uas(b, cdb, data).map_err(|_| ())?;
            return if n == data.map_or(0, |d| d.1) { Ok(()) } else { Err(()) };
        }
        self.tag = self.tag.wrapping_add(1);
        let (into, len) = data.unwrap_or((false, 0));
        let cbw = msc::cbw(self.tag, len, into, cdb);
        let ms = self.how_long(b, cdb);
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

/// A disk being looked at: what `scsi::identify` asks goes to it.
struct Probe<'a> {
    u: &'a mut Unit,
    b: &'a mut dyn Bulk,
    /// It said no once, not that it was starting.
    told: bool,
}

impl scsi::Unit for Probe<'_> {
    fn ask(&mut self, cdb: &[u8], out: &mut [u8]) -> Result<(), Outcome> {
        let data = (!out.is_empty()).then_some((true, out.len() as u32));
        if self.u.uas {
            let n = (self.u.uas(self.b, cdb, data)? as usize).min(out.len());
            out[n..].fill(0);
            // SAFETY: as below.
            unsafe { core::ptr::copy_nonoverlapping(self.u.data[0] as *const u8, out.as_mut_ptr(), n) };
            return Ok(());
        }
        let r = self.u.scsi(self.b, cdb, data);
        // SAFETY: the disk's first data page; answers are far shorter.
        unsafe { core::ptr::copy_nonoverlapping(self.u.data[0] as *const u8, out.as_mut_ptr(), out.len()) };
        r.map_err(|_| Outcome::Failed)
    }

    fn pause(&mut self, starting: bool) -> bool {
        // From the timer, `Unit::start` asks again later.
        if starting && self.b.hot() {
            return false;
        }
        // What was just plugged in says so first, and is ready: no wait, the
        // desktop would stand still for it.
        if starting || core::mem::replace(&mut self.told, true) {
            delay(100);
        }
        !self.u.failed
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
    is: scsi::Disk,
    /// It speaks UAS.
    pub uas: bool,
}

#[derive(Debug)]
pub struct IoError;

const NAMES: [&str; MAX_DISKS] = ["usb0", "usb1", "usb2", "usb3"];

impl UsbDisk {
    /// Disk `u`, at place `index`, once it has started.
    pub fn new(index: usize, u: &Unit) -> Option<UsbDisk> {
        u.starting.is_none().then_some(UsbDisk { index, gen: u.gen, is: u.is, uas: u.uas })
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

    pub fn sectors(&self) -> u64 {
        self.is.sectors
    }

    pub fn shift(&self) -> u8 {
        self.is.shift
    }

    pub fn model(&self) -> &str {
        self.is.model()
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
    fn holds(&self, lba: u64, len: usize) -> Result<(), IoError> {
        let end = lba.checked_add((len / msc::SECTOR as usize) as u64);
        if !len.is_multiple_of(msc::SECTOR as usize) || lba >= self.is.sectors || end.is_none_or(|end| end > self.is.sectors) {
            return Err(IoError);
        }
        Ok(())
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors), `MANY`
    /// bytes a command.
    pub fn read(&self, mut lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks_mut(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|u, b| {
                u.scsi(b, &scsi::read(lba >> self.is.shift, (n >> self.is.shift) as u16), Some((true, part.len() as u32)))?;
                for (to, from) in part.chunks_mut(PAGE as usize).zip(u.data) {
                    // SAFETY: one of the disk's own pages, a page at most.
                    unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to.as_mut_ptr(), to.len()) };
                }
                Ok(())
            })?;
            lba += n as u64;
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from sector `lba` on, as `read`.
    pub fn write(&self, mut lba: u64, buf: &[u8]) -> Result<(), IoError> {
        self.holds(lba, buf.len())?;
        for part in buf.chunks(MANY) {
            let n = part.len() as u32 / msc::SECTOR;
            self.with(|u, b| {
                for (from, to) in part.chunks(PAGE as usize).zip(u.data) {
                    // SAFETY: as in `read`.
                    unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), to as *mut u8, from.len()) };
                }
                u.scsi(b, &scsi::write(lba >> self.is.shift, (n >> self.is.shift) as u16), Some((false, part.len() as u32)))
            })?;
            lba += n as u64;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.with(|u, b| u.flush(b))
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        self.is.unmap.min(u32::MAX >> self.is.shift) << self.is.shift
    }

    pub fn discard(&self, lba: u64, n: u32) -> Result<(), IoError> {
        let (cdb, list) = scsi::unmap(lba >> self.is.shift, n >> self.is.shift);
        self.with(|u, b| {
            // SAFETY: one of the disk's own pages.
            unsafe { core::ptr::copy_nonoverlapping(list.as_ptr(), u.data[0] as *mut u8, list.len()) };
            u.scsi(b, &cdb, Some((false, list.len() as u32)))
        })
    }
}
