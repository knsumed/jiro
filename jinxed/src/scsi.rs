//! SCSI disks behind the controllers jinxed knows: virtio-scsi, VMware's
//! pvscsi, LSI's 53C8xx, MPT and MegaRAID, AMD's 53C974, and UFS. Each host
//! takes one command at a time, its data in 64 KiB of its own; what a disk
//! is and what its errors mean is the same for all
//! (`jinxed::storage::scsi`).

mod esp;
mod megasas;
mod mpt;
mod pvscsi;
mod siop;
mod ufs;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::MemRegion;
use jinxed::storage::scsi::{self, Answer, Outcome, Unit, MAX_LUNS, TRIES};
use jinxed::storage::{runs, MAX_RUN, SECTOR};

use crate::block::IoError;
use crate::regs::{delay_us, Regs};
use crate::virtio_disk::{self, Virtio};

pub const MAX_DISKS: usize = 8;

/// How long a controller may take for a command, in µs.
const COMMAND_US: u32 = 30_000_000;

#[derive(Clone, Copy)]
enum Host {
    Virtio(Virtio),
    Pvscsi(pvscsi::Pvscsi),
    Mpt(mpt::Mpt),
    Megasas(megasas::Megasas),
    Ufs(ufs::Ufs),
    Siop(siop::Siop),
    Esp(esp::Esp),
}

impl Host {
    /// Runs `cdb` on a target's unit, `len` bytes read into the host's
    /// buffer or written from it.
    fn command(&self, target: u16, lun: u16, cdb: &[u8], len: u32, write: bool) -> Result<Answer, IoError> {
        match self {
            Host::Virtio(h) => h.scsi(target, lun, cdb, len, write),
            Host::Pvscsi(h) => h.command(target, lun, cdb, len, write),
            Host::Mpt(h) => h.command(target, lun, cdb, len, write),
            Host::Megasas(h) => h.command(target, cdb, len, write),
            Host::Ufs(h) => h.command(target, cdb, len, write),
            Host::Siop(h) => h.command(target, lun, cdb, len, write),
            Host::Esp(h) => h.command(target, lun, cdb, len, write),
        }
    }

    fn buf(&self) -> Regs {
        match self {
            Host::Virtio(h) => h.buf,
            Host::Pvscsi(h) => h.buf,
            Host::Mpt(h) => h.buf,
            Host::Megasas(h) => h.buf,
            Host::Ufs(h) => h.buf,
            Host::Siop(h) => h.buf,
            Host::Esp(h) => h.buf,
        }
    }

    fn driver(&self) -> &'static str {
        match self {
            Host::Virtio(_) => "virtio-scsi",
            Host::Pvscsi(_) => "pvscsi",
            Host::Mpt(h) if h.targets == jinxed::storage::mpt::PARALLEL => "LSI 53C1030",
            Host::Mpt(_) => "LSI SAS",
            Host::Megasas(_) => "MegaRAID",
            Host::Ufs(_) => "UFS",
            Host::Siop(_) => "LSI 53C8xx",
            Host::Esp(_) => "AMD 53C974",
        }
    }

    /// The targets a disk may be at, and whether each may have several
    /// units.
    fn targets(&self) -> (u16, bool) {
        match self {
            Host::Virtio(_) => (256, true),
            Host::Pvscsi(_) => (64, true),
            Host::Mpt(h) => (h.targets, true),
            Host::Megasas(_) => (2 * jinxed::storage::megasas::LOGICAL, false),
            Host::Ufs(_) => (jinxed::storage::ufs::UNITS, false),
            Host::Siop(h) => (h.targets(), true),
            Host::Esp(_) => (8, true),
        }
    }
}

impl From<Outcome> for IoError {
    fn from(_: Outcome) -> IoError {
        IoError
    }
}

#[derive(Clone, Copy)]
struct At {
    host: Host,
    target: u16,
    lun: u16,
}

impl At {
    /// `cdb`, again when the disk was not ready for it: the bytes moved.
    fn run(&self, cdb: &[u8], len: u32, write: bool) -> Result<u32, Outcome> {
        for i in 0..TRIES {
            match self.host.command(self.target, self.lun, cdb, len, write) {
                Ok((Some(Outcome::Good), n)) => return Ok(n),
                Ok((Some(Outcome::Again), _)) => delay_us(10_000 << i),
                Ok((Some(o), _)) => return Err(o),
                _ => return Err(Outcome::Failed),
            }
        }
        Err(Outcome::Again)
    }
}

impl Unit for At {
    fn ask(&mut self, cdb: &[u8], out: &mut [u8]) -> Result<(), Outcome> {
        self.host.buf().zero(0, out.len() as u64);
        let r = self.run(cdb, out.len() as u32, false);
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.host.buf().r8(i as u64);
        }
        r.map(|_| ())
    }

    fn pause(&mut self, _: bool) -> bool {
        delay_us(100_000);
        true
    }
}

#[derive(Clone, Copy)]
pub struct Disk {
    at: At,
    index: u8,
    is: scsi::Disk,
}

/// The hosts, handed to `each` as they start.
fn hosts(frames: &mut FrameAllocator, ram: &[MemRegion], mut each: impl FnMut(Host)) {
    virtio_disk::scsi_hosts(frames, ram, |h| each(Host::Virtio(h)));
    pvscsi::hosts(frames, ram, |h| each(Host::Pvscsi(h)));
    mpt::hosts(frames, ram, |h| each(Host::Mpt(h)));
    megasas::hosts(frames, ram, |h| each(Host::Megasas(h)));
    ufs::hosts(frames, ram, |h| each(Host::Ufs(h)));
    siop::hosts(frames, ram, |h| each(Host::Siop(h)));
    esp::hosts(frames, |h| each(Host::Esp(h)));
}

impl Disk {
    /// The disks behind every host, into `out`.
    pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion], out: &mut [Option<Disk>; MAX_DISKS]) {
        let mut n = 0;
        hosts(frames, ram, |host| {
            let (targets, units) = host.targets();
            let before = n;
            // Those on a parallel bus reset it after an error, and go on:
            // one bad disk hides no other. (Two may take a minute.)
            let mut errors = if matches!(host, Host::Siop(_) | Host::Esp(_)) { 1 } else { 0 };
            for target in 0..targets {
                // A MegaRAID shows its arrays, and the disks themselves only
                // when there is no array.
                if n == MAX_DISKS || (matches!(host, Host::Megasas(_)) && target == jinxed::storage::megasas::LOGICAL && n > before) {
                    return;
                }
                let mut at = At { host, target, lun: 0 };
                match host.command(target, 0, &jinxed::usb::msc::INQUIRY, jinxed::usb::msc::INQUIRY_LEN as u32, false) {
                    Ok((None, _)) => continue,
                    Ok(_) => {}
                    Err(_) if errors > 0 => {
                        errors -= 1;
                        continue;
                    }
                    // It stopped answering.
                    Err(_) => return,
                }
                let mut luns = [0; MAX_LUNS];
                let k = if units { scsi::luns(&mut at, &mut luns) } else { 1 };
                for &lun in &luns[..k] {
                    at.lun = lun;
                    if let Some(is) = scsi::identify(&mut at, false).ok().filter(|_| n < MAX_DISKS) {
                        out[n] = Some(Disk { at, index: n as u8, is });
                        n += 1;
                    }
                }
            }
        });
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

    pub fn driver(&self) -> &'static str {
        self.at.host.driver()
    }

    pub fn name(&self) -> &'static str {
        ["scsi0", "scsi1", "scsi2", "scsi3", "scsi4", "scsi5", "scsi6", "scsi7"][self.index as usize % MAX_DISKS]
    }

    /// Reads the sectors from `lba` on into `buf` (whole blocks).
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.is.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &mut buf[part];
            let blocks = (part.len() / SECTOR) >> self.is.shift;
            let n = self.at.run(&scsi::read(at >> self.is.shift, blocks as u16), part.len() as u32, false)?;
            if n != part.len() as u32 {
                return Err(IoError);
            }
            unsafe { core::ptr::copy_nonoverlapping(self.at.host.buf().0 as *const u8, part.as_mut_ptr(), part.len()) };
        }
        Ok(())
    }

    /// Writes `buf` (whole blocks) from `lba` on.
    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.is.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &buf[part];
            let blocks = (part.len() / SECTOR) >> self.is.shift;
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), self.at.host.buf().0 as *mut u8, part.len()) };
            let n = self.at.run(&scsi::write(at >> self.is.shift, blocks as u16), part.len() as u32, true)?;
            if n != part.len() as u32 {
                return Err(IoError);
            }
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), IoError> {
        match self.at.run(&scsi::SYNC_CACHE, 0, false) {
            // One that does not know the command holds nothing back.
            Ok(_) | Err(Outcome::Refused) => Ok(()),
            Err(_) => Err(IoError),
        }
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        self.is.unmap.min(u32::MAX >> self.is.shift) << self.is.shift
    }

    pub fn discard(&self, lba: u64, n: u32) -> Result<(), IoError> {
        let (cdb, list) = scsi::unmap(lba >> self.is.shift, n >> self.is.shift);
        self.at.host.buf().put_bytes(0, &list);
        self.at.run(&cdb, list.len() as u32, true)?;
        Ok(())
    }
}
