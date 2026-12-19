//! The disks: an NVMe disk, the SATA disks behind AHCI, the IDE (ATA)
//! disk, in that order. Looked for once, at boot.

use core::ptr::addr_of_mut;

use kiro::memory::frames::FrameAllocator;
use kiro::memory::MemRegion;
use kiro::storage::SECTOR;

use crate::ahci::Ahci;
use crate::arch::ata::Ata;
use crate::nvme::Nvme;

#[derive(Clone, Copy)]
pub enum Blk {
    Ata(Ata),
    Sata(Ahci),
    Nvme(Nvme),
}

#[derive(Debug)]
pub struct IoError;

impl Blk {
    pub fn sectors(&self) -> u32 {
        match self {
            Blk::Ata(d) => d.sectors(),
            Blk::Sata(d) => d.sectors(),
            Blk::Nvme(d) => d.sectors(),
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Blk::Ata(d) => d.model(),
            Blk::Sata(d) => d.model(),
            Blk::Nvme(d) => d.model(),
        }
    }

    /// Its name in the logs and the settings.
    pub fn name(&self) -> &'static str {
        match self {
            Blk::Ata(_) => "ata0",
            Blk::Sata(d) => d.name(),
            Blk::Nvme(_) => "nvme0",
        }
    }

    pub fn read(&self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.read(lba, buf).map_err(|_| IoError),
            Blk::Sata(d) => d.read(lba, buf).map_err(|_| IoError),
            Blk::Nvme(d) => d.read(lba, buf).map_err(|_| IoError),
        }
    }

    pub fn write(&self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.write(lba, buf).map_err(|_| IoError),
            Blk::Sata(d) => d.write(lba, buf).map_err(|_| IoError),
            Blk::Nvme(d) => d.write(lba, buf).map_err(|_| IoError),
        }
    }

    pub fn flush(&self) -> Result<(), IoError> {
        match self {
            Blk::Ata(d) => d.flush().map_err(|_| IoError),
            Blk::Sata(d) => d.flush().map_err(|_| IoError),
            Blk::Nvme(d) => d.flush().map_err(|_| IoError),
        }
    }
}

/// Disks kiro keeps: one NVMe, the SATA ones, one ATA.
pub const MAX: usize = 2 + crate::ahci::MAX_DISKS;

struct Found {
    looked: bool,
    disks: [Option<Blk>; MAX],
    n: usize,
}

static mut FOUND: Found = Found { looked: false, disks: [None; MAX], n: 0 };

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
    }
    &f.disks[..f.n]
}
