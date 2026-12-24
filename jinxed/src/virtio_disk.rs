//! The disks of virtual machines (QEMU, KVM, most clouds): virtio-blk, and
//! the transport of virtio-scsi (`scsi.rs`), through the legacy I/O ports or
//! the modern registers. Polled, one request at a time
//! (`jinxed::storage::virtio`).

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::nic::virtq::{Layout, NEXT, WRITE};
use jinxed::storage::scsi::Answer;
use jinxed::storage::virtio::*;
use jinxed::storage::{runs, MAX_RUN, SECTOR};

use crate::arch::{inb, inl, inw, outb, outl, outw};
use crate::block::IoError;
use crate::pci;
use crate::regs::{until, wait, Regs};

pub const MAX_DISKS: usize = 4;

/// How long the device may take to reset, and for a request, in µs.
const RESET_US: u32 = 1_000_000;
const REQUEST_US: u32 = 30_000_000;

// Legacy registers, from the I/O BAR; the device's own fields come last.
const FEATURES: u16 = 0x00;
const GUEST_FEATURES: u16 = 0x04;
const QUEUE_PFN: u16 = 0x08;
const QUEUE_SIZE: u16 = 0x0C;
const QUEUE_SELECT: u16 = 0x0E;
const QUEUE_NOTIFY: u16 = 0x10;
const STATUS: u16 = 0x12;
const CONFIG: u16 = 0x14;
// Modern ones, in the common part.
const M_FEATURE_SELECT: u64 = 0x00;
const M_FEATURE: u64 = 0x04;
const M_GUEST_SELECT: u64 = 0x08;
const M_GUEST: u64 = 0x0C;
const M_STATUS: u64 = 0x14;
const M_SELECT: u64 = 0x16;
const M_SIZE: u64 = 0x18;
const M_ENABLE: u64 = 0x1C;
const M_NOTIFY: u64 = 0x1E;
const M_DESC: u64 = 0x20;
/// Entries jinxed uses of a modern queue: three make a request.
const ENTRIES: u16 = 16;

// The device's page: the request's header, its answer, and whether it is
// not used any more (a request ran past its time limit and the device did
// not start again: it may still write to the buffer later).
const HEADER: u64 = 0;
const ANSWER: u64 = 0x100;
const DEAD: u64 = 0x200;

#[derive(Clone, Copy)]
enum Way {
    Legacy(u16),
    /// The common part, the device's own, and the queue's notify register.
    Modern(Regs, Regs, Regs),
}

/// A device with its one queue.
#[derive(Clone, Copy)]
pub struct Virtio {
    way: Way,
    /// The queue used, and the features wanted.
    which: u16,
    want: u64,
    l: Layout,
    queue: Regs,
    page: Regs,
    pub buf: Regs,
}

impl Virtio {
    /// Starts `dev`: queue `which`, and the features taken among `want`.
    fn new(dev: &pci::Device, which: u16, want: u64, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<(Virtio, u64)> {
        let modern = modern(|at| dev.read(at));
        let mut step = (0, 0);
        let way = match modern {
            Some(m) => {
                dev.enable_memory_and_dma();
                let common = Regs::map(dev, m.common.bar, m.common.at as u64, COMMON_LEN as u64, frames, ram)?;
                let config = Regs::map(dev, m.config.bar, m.config.at as u64, m.config.len.min(PAGE as u32) as u64, frames, ram)?;
                // The queue's own place in it is known once it is chosen.
                let bell = Regs::map(dev, m.notify.bar, m.notify.at as u64, m.notify.len.min(4 * PAGE as u32) as u64, frames, ram)?;
                step = (m.notify_step as u64, m.notify.len.min(4 * PAGE as u32) as u64);
                Way::Modern(common, config, bell)
            }
            None => {
                let io = dev.io_bar(0)?;
                dev.enable_io_and_dma();
                Way::Legacy(io)
            }
        };
        let mut v = Virtio { way, which, want, l: Layout::new(ENTRIES)?, queue: Regs(0), page: Regs(0), buf: Regs(0) };
        let features = v.begin()?;
        let size = match v.way {
            Way::Legacy(io) => unsafe { inw(io + QUEUE_SIZE) },
            Way::Modern(common, _, ref mut bell) => {
                let at = common.r16(M_NOTIFY) as u64 * step.0;
                if at + 2 > step.1 {
                    return None;
                }
                bell.0 += at;
                common.r16(M_SIZE).min(ENTRIES)
            }
        };
        v.l = Layout::new(size).filter(|l| l.size >= 4)?;
        v.queue = Regs::frames(frames, v.l.bytes / PAGE)?;
        v.page = Regs::frames(frames, 1)?;
        v.buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
        v.go()?;
        Some((v, features))
    }

    fn status(&self) -> u8 {
        match self.way {
            Way::Legacy(io) => unsafe { inb(io + STATUS) },
            Way::Modern(common, ..) => common.r8(M_STATUS),
        }
    }

    fn set_status(&self, v: u8) {
        match self.way {
            Way::Legacy(io) => unsafe { outb(io + STATUS, v) },
            Way::Modern(common, ..) => common.w8(M_STATUS, v),
        }
    }

    /// Resets the device, and agrees with it on the features: those taken.
    fn begin(&self) -> Option<u64> {
        self.set_status(0);
        if !until(RESET_US, || self.status() == 0) {
            return None;
        }
        self.set_status(ACKNOWLEDGE);
        self.set_status(ACKNOWLEDGE | DRIVER);
        match self.way {
            Way::Legacy(io) => unsafe {
                let f = inl(io + FEATURES) & self.want as u32;
                outl(io + GUEST_FEATURES, f);
                outw(io + QUEUE_SELECT, self.which);
                Some(f as u64)
            },
            Way::Modern(common, ..) => {
                let half = |n: u32| {
                    common.w32(M_FEATURE_SELECT, n);
                    common.r32(M_FEATURE) as u64
                };
                let f = (half(0) | half(1) << 32) & (self.want | VERSION_1 | ACCESS_PLATFORM);
                for n in 0..2 {
                    common.w32(M_GUEST_SELECT, n);
                    common.w32(M_GUEST, (f >> (32 * n)) as u32);
                }
                self.set_status(ACKNOWLEDGE | DRIVER | FEATURES_OK);
                common.w16(M_SELECT, self.which);
                (f & VERSION_1 != 0 && self.status() & FEATURES_OK != 0).then_some(f)
            }
        }
    }

    /// Gives the device its queue, empty, and lets it work.
    fn go(&self) -> Option<()> {
        self.queue.zero(0, self.l.bytes);
        let mut ready = ACKNOWLEDGE | DRIVER | DRIVER_OK;
        match self.way {
            // The legacy register holds a page number of 32 bits.
            Way::Legacy(io) => unsafe { outl(io + QUEUE_PFN, u32::try_from(self.queue.0 / PAGE).ok()?) },
            Way::Modern(common, ..) => {
                common.w16(M_SIZE, self.l.size);
                for (i, at) in [0, self.l.avail, self.l.used].into_iter().enumerate() {
                    let at = self.queue.0 + at;
                    common.put(M_DESC + 8 * i as u64, &[at as u32, (at >> 32) as u32]);
                }
                common.w16(M_ENABLE, 1);
                ready |= FEATURES_OK;
            }
        }
        self.set_status(ready);
        (self.status() & 0xC0 == 0).then_some(())
    }

    fn config(&self, at: u32) -> u32 {
        match self.way {
            Way::Legacy(io) => unsafe { inl(io + CONFIG + at as u16) },
            Way::Modern(_, config, _) => config.r32(at as u64),
        }
    }

    /// Hands the device a request, its parts (address, bytes, whether the
    /// device writes them), and waits until it is done.
    fn run(&self, parts: &[(u64, u32, bool)]) -> Result<(), IoError> {
        if self.page.r32(DEAD) != 0 {
            return Err(IoError);
        }
        let used = parts.iter().filter(|p| p.1 > 0);
        let last = used.clone().count() - 1;
        for (i, &(at, len, write)) in used.enumerate() {
            let d = self.l.desc(i as u16);
            let flags = if write { WRITE } else { 0 } | if i < last { NEXT } else { 0 };
            self.queue.put(d, &[at as u32, (at >> 32) as u32, len, flags as u32 | (i as u32 + 1) << 16]);
        }
        let n = self.queue.r16(self.l.avail_idx());
        self.queue.w16(self.l.avail_entry(n), 0);
        self.queue.w16(self.l.avail_idx(), n.wrapping_add(1));
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        match self.way {
            Way::Legacy(io) => unsafe { outw(io + QUEUE_NOTIFY, self.which) },
            Way::Modern(_, _, bell) => bell.w16(0, self.which),
        }
        let mut polls = 0u32;
        let done = wait(REQUEST_US, || {
            polls += 1;
            if self.queue.r16(self.l.used_idx()) == n.wrapping_add(1) {
                return Some(true);
            }
            // Broken (0x40: it wants a reset), or taken out (all ones).
            (polls.is_multiple_of(1024) && self.status() & 0x40 != 0).then_some(false)
        });
        if done == Some(true) {
            return Ok(());
        }
        if self.begin().and_then(|_| self.go()).is_none() {
            self.page.w32(DEAD, 1);
        }
        Err(IoError)
    }

    /// One virtio-scsi command, its data in `buf`.
    pub fn scsi(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        self.page.put_bytes(HEADER, &scsi_request(target as u8, lun, cdb));
        self.page.zero(ANSWER, SCSI_RESPONSE as u64);
        let data = (self.buf.0, len, !write);
        let (ask, answer) = ((self.page.0 + HEADER, SCSI_REQUEST as u32, false), (self.page.0 + ANSWER, SCSI_RESPONSE as u32, true));
        // What the device reads comes first.
        self.run(&if write { [ask, data, answer] } else { [ask, answer, data] })?;
        Ok(match scsi_response(&self.page.bytes(ANSWER)) {
            Some((o, left)) => (Some(o), len.saturating_sub(left)),
            None => (None, 0),
        })
    }
}

/// The virtio-scsi controllers, handed to `each` as they start.
pub fn scsi_hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Virtio)) {
    for dev in pci::devices().filter(|d| matches!(d.vendor_device(), (0x1AF4, 0x1004 | 0x1048))) {
        // Queue 0 is for control and 1 for events: jinxed uses neither.
        if let Some((v, _)) = Virtio::new(&dev, 2, 0, frames, ram) {
            each(v);
        }
    }
}

/// A virtio-blk disk.
#[derive(Clone, Copy)]
pub struct Disk {
    v: Virtio,
    blk: Blk,
    index: u8,
    flushes: bool,
}

impl Disk {
    /// The virtio-blk disks, into `out`.
    pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion], out: &mut [Option<Disk>; MAX_DISKS]) {
        let mut n = 0;
        for dev in pci::devices().filter(|d| matches!(d.vendor_device(), (0x1AF4, 0x1001 | 0x1042))) {
            if n == MAX_DISKS {
                break;
            }
            let Some((v, features)) = Virtio::new(&dev, 0, BLK_FEATURES, frames, ram) else { continue };
            if let Some(blk) = blk(features, |at| v.config(at)) {
                out[n] = Some(Disk { v, blk, index: n as u8, flushes: features & FLUSH != 0 });
                n += 1;
            }
        }
    }

    pub fn sectors(&self) -> u32 {
        self.blk.sectors
    }

    pub fn shift(&self) -> u8 {
        self.blk.shift
    }

    pub fn model(&self) -> &str {
        "virtio disk"
    }

    pub fn name(&self) -> &'static str {
        ["virtio0", "virtio1", "virtio2", "virtio3"][self.index as usize % MAX_DISKS]
    }

    fn request(&self, kind: u32, sector: u64, len: usize, into: bool) -> Result<(), IoError> {
        let p = self.v.page;
        p.put_bytes(HEADER, &blk_header(kind, sector));
        p.w8(ANSWER, 0xFF);
        self.v.run(&[(p.0 + HEADER, 16, false), (self.v.buf.0, len as u32, into), (p.0 + ANSWER, 1, true)])?;
        if p.r8(ANSWER) == 0 { Ok(()) } else { Err(IoError) }
    }

    pub fn read(&self, lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.blk.sectors, lba, buf.len(), self.blk.most).ok_or(IoError)? {
            let part = &mut buf[part];
            self.request(BLK_IN, at, part.len(), true)?;
            unsafe { core::ptr::copy_nonoverlapping(self.v.buf.0 as *const u8, part.as_mut_ptr(), part.len()) };
        }
        Ok(())
    }

    pub fn write(&self, lba: u32, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.blk.sectors, lba, buf.len(), self.blk.most).ok_or(IoError)? {
            let part = &buf[part];
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), self.v.buf.0 as *mut u8, part.len()) };
            self.request(BLK_OUT, at, part.len(), false)?;
        }
        Ok(())
    }

    /// A device without the command keeps nothing it has not written.
    pub fn flush(&self) -> Result<(), IoError> {
        if self.flushes { self.request(BLK_FLUSH, 0, 0, false) } else { Ok(()) }
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        self.blk.discard
    }

    pub fn discard(&self, lba: u32, n: u32) -> Result<(), IoError> {
        self.v.buf.put_bytes(0, &blk_discard(lba as u64, n));
        self.request(BLK_DISCARD, 0, 16, false)
    }
}
