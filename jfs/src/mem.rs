//! A disk in memory, for tests and for `mkjfs`.

use std::vec::Vec;

use crate::{Disk, Error, SECTOR};

pub struct MemDisk {
    pub bytes: Vec<u8>,
}

impl MemDisk {
    pub fn new(sectors: u32) -> MemDisk {
        MemDisk { bytes: std::vec![0; sectors as usize * SECTOR] }
    }

    pub fn sector(&self, lba: u64) -> &[u8] {
        &self.bytes[lba as usize * SECTOR..(lba as usize + 1) * SECTOR]
    }
}

impl Disk for MemDisk {
    fn sectors(&self) -> u64 {
        (self.bytes.len() / SECTOR) as u64
    }

    fn read(&mut self, lba: u64, buf: &mut [u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors() {
            return Err(Error::Io);
        }
        buf.copy_from_slice(self.sector(lba));
        Ok(())
    }

    fn write(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), Error> {
        if lba >= self.sectors() {
            return Err(Error::Io);
        }
        let at = lba as usize * SECTOR;
        self.bytes[at..at + SECTOR].copy_from_slice(buf);
        Ok(())
    }

    fn discard(&mut self, lba: u64, n: u32) {
        self.bytes[lba as usize * SECTOR..][..n as usize * SECTOR].fill(0);
    }
}
