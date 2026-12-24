//! The disks: an NVMe disk, the SATA disks behind AHCI, the IDE (ATA)
//! disk, the USB disks, in that order. Looked for once, at boot (the USB
//! ones by `xhci::init`, which runs first).

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::storage::SECTOR;

use crate::ahci::Ahci;
use crate::arch::ata::Ata;
use crate::arch::outb;
use crate::nvme::Nvme;
use crate::xhci::UsbDisk;

/// Microseconds, about, jinxed waited for the disks inside the PC so far:
/// what reading them cost, as jinxed has no clock running then
/// (`xhci::polls` for the USB ones).
pub static WAITED: AtomicU64 = AtomicU64::new(0);

/// Waits about `us` µs for one of them.
pub fn delay_us(us: u32) {
    for _ in 0..us {
        // SAFETY: a port nothing listens to.
        unsafe { outb(0x80, 0) };
    }
    WAITED.fetch_add(us as u64, Relaxed);
}

#[derive(Clone, Copy)]
pub enum Blk {
    Ata(Ata),
    Sata(Ahci),
    Nvme(Nvme),
    Usb(UsbDisk),
}

#[derive(Debug)]
pub struct IoError;

impl Blk {
    pub fn sectors(&self) -> u32 {
        match self {
            Blk::Ata(d) => d.sectors(),
            Blk::Sata(d) => d.sectors(),
            Blk::Nvme(d) => d.sectors(),
            Blk::Usb(d) => d.sectors(),
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Blk::Ata(d) => d.model(),
            Blk::Sata(d) => d.model(),
            Blk::Nvme(d) => d.model(),
            Blk::Usb(d) => d.model(),
        }
    }

    /// A disk that can be plugged in by anyone near the PC (USB).
    pub fn removable(&self) -> bool {
        matches!(self, Blk::Usb(_))
    }

    /// Whether `other` is this very disk.
    pub fn same(&self, other: &Blk) -> bool {
        match (self, other) {
            (Blk::Usb(a), Blk::Usb(b)) => a.same(b),
            _ => self.name() == other.name(),
        }
    }

    /// Its name in the logs and the settings.
    pub fn name(&self) -> &'static str {
        match self {
            Blk::Ata(_) => "ata0",
            Blk::Sata(d) => d.name(),
            Blk::Nvme(_) => "nvme0",
            Blk::Usb(d) => d.name(),
        }
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors).
    pub fn read(&self, lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.read(lba, buf).map_err(|_| IoError),
            Blk::Sata(d) => d.read(lba, buf).map_err(|_| IoError),
            Blk::Nvme(d) => d.read(lba, buf).map_err(|_| IoError),
            Blk::Usb(d) => d.read_many(lba, buf).map_err(|_| IoError),
        }
    }

    /// Writes `buf` (whole sectors) from `lba` on.
    pub fn write(&self, lba: u32, buf: &[u8]) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.write(lba, buf).map_err(|_| IoError),
            Blk::Sata(d) => d.write(lba, buf).map_err(|_| IoError),
            Blk::Nvme(d) => d.write(lba, buf).map_err(|_| IoError),
            Blk::Usb(d) => d.write_many(lba, buf).map_err(|_| IoError),
        }
    }

    pub fn flush(&self) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.flush().map_err(|_| IoError),
            Blk::Sata(d) => d.flush().map_err(|_| IoError),
            Blk::Nvme(d) => d.flush().map_err(|_| IoError),
            Blk::Usb(d) => d.flush().map_err(|_| IoError),
        }
    }
}

/// Disks jinxed keeps: one NVMe, the SATA ones, one ATA, the USB ones.
pub const MAX: usize = 2 + crate::ahci::MAX_DISKS + crate::xhci::MAX_DISKS;

struct Found {
    looked: bool,
    disks: [Option<Blk>; MAX],
    n: usize,
    /// The disks arcane may be installed on: not the stick it came from.
    targets: [Option<Blk>; MAX],
    n_targets: usize,
}

static mut FOUND: Found = Found { looked: false, disks: [None; MAX], n: 0, targets: [None; MAX], n_targets: 0 };

/// Whether `b` holds arcane's ISO, as the stick it was started from does.
fn is_arcane_stick(b: &Blk) -> bool {
    let mut s = [0u8; SECTOR];
    b.read(jinxed::storage::ISO_PVD_SECTOR, &mut s).is_ok() && jinxed::storage::arcane_iso(&s)
}

/// The disks the installer offers: every disk but those that hold arcane's
/// own ISO (the stick it was started from), in the same order.
pub fn targets() -> &'static [Option<Blk>] {
    // SAFETY: filled once by `detect`, at boot, then only read.
    let f = unsafe { &*addr_of_mut!(FOUND) };
    &f.targets[..f.n_targets]
}

/// The disks, the first time looked for, in order: NVMe, SATA, ATA.
pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion]) -> &'static [Option<Blk>] {
    // SAFETY: at boot, before any task, and then only read.
    let f = unsafe { &mut *addr_of_mut!(FOUND) };
    if !f.looked {
        f.looked = true;
        let mut add = |b: Blk| {
            if f.n < MAX {
                f.disks[f.n] = Some(b);
                f.n += 1;
            }
        };
        if let Some(d) = Nvme::detect(frames, ram) {
            add(Blk::Nvme(d));
        }
        let mut sata = [None; crate::ahci::MAX_DISKS];
        let n = Ahci::detect(frames, ram, &mut sata);
        for d in sata[..n].iter().flatten() {
            add(Blk::Sata(*d));
        }
        if let Some(d) = Ata::detect() {
            add(Blk::Ata(d));
        }
        for d in crate::xhci::disks() {
            add(Blk::Usb(d));
        }
        for b in f.disks[..f.n].iter().flatten() {
            if !is_arcane_stick(b) {
                f.targets[f.n_targets] = Some(*b);
                f.n_targets += 1;
            }
        }
    }
    &f.disks[..f.n]
}
