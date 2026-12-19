//! The disk jiro uses: an NVMe disk, else a SATA disk behind AHCI, else
//! the IDE (ATA) disk. Looked for once, at boot.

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
            Blk::Sata(_) => "sata0",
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

/// None: not looked for yet; Some(found).
static mut FOUND: Option<Option<Blk>> = None;

/// The disk: the first call looks for it, later calls give the same one.
pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Blk> {
    // SAFETY: at boot, before any task, and then only read.
    let found = unsafe { &mut *addr_of_mut!(FOUND) };
    *found.get_or_insert_with(|| {
        Nvme::detect(frames, ram)
            .map(Blk::Nvme)
            .or_else(|| Ahci::detect(frames, ram).map(Blk::Sata))
            .or_else(|| Ata::detect().map(Blk::Ata))
    })
}
